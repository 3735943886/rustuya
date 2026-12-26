//! UDP LAN-discovery driver: a thin tokio loop over the pure `rustuya-core`
//! [`Discovery`](rustuya_core::discovery::Discovery) FSM (MILESTONES M2.3).
//!
//! The driver owns only I/O — it binds the well-known UDP ports (shared via
//! `SO_REUSEADDR`/`SO_REUSEPORT`), reads datagrams, sends active probes to the
//! broadcast address (`SO_BROADCAST`), and injects `now`/RNG. The FSM owns every
//! decision: which packets are devices, dedup by TTL, and the probe cadence.
//!
//! Shape mirrors the device driver: one reader task per bound socket funnels
//! datagrams into a single channel, and one actor task runs
//! `select!{datagram, scan-demand, control, one poll_timeout timer}` → drain
//! `poll_transmit → broadcast socket` / `poll_event → discovered bus + routes`.
//! Active probing is **on demand** (a batch-coalesced `want` signal), never a
//! perpetual beat; passive receive is always on.

use std::collections::BTreeMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration as StdDuration, Instant as StdInstant};

use rand::rngs::StdRng;
use socket2::{Domain, Protocol, Socket, Type};
use tokio::net::UdpSocket;
use tokio::sync::{broadcast, mpsc, watch};
use tokio::task::JoinSet;
use tokio::time::Instant as TokioInstant;

use rustuya_core::Version;
use rustuya_core::discovery::{Config as CoreConfig, Discovery as DiscoveryFsm, Event, Input};
use rustuya_core::time::Instant as CoreInstant;

use crate::actor::Cmd;
use crate::error::{Result, TuyaError};
use crate::join_host_port;

/// A discovered device announcement (re-exported from the core).
pub use rustuya_core::discovery::DeviceInfo;

/// The standard Tuya discovery ports the driver listens on by default.
const DEFAULT_PORTS: &[u16] = &[6666, 6667, 7000];

/// Devices seen so far, `id → (latest info, when it was last seen)`. Shared
/// between the actor (writer) and the handle (reader), so `find` can resolve an
/// already-discovered device immediately instead of only awaiting the next
/// (dedup-suppressed) announcement. The timestamp is exposed via
/// [`Discovery::last_seen`] so callers judge staleness themselves — the map keeps
/// no hidden freshness policy: reads are not time-filtered, and a stale entry for
/// a departed device is harmless (a connect to it just fails). Size is bounded by
/// `max_devices`, not by a clock — when full, the longest-silent entry makes room
/// (see [`remember`]). A live device re-announces and stays fresh, so what goes is
/// the departed or the forged; the bound matters because an announcement's id is
/// attacker-chosen on an open LAN.
type Known = Arc<Mutex<BTreeMap<String, (DeviceInfo, StdInstant)>>>;

/// A registered device's reconnect route: where to deliver a targeted wake, plus
/// the TCP port to rebuild `ip:port` from an announced IP.
struct Route {
    /// **Weak** on purpose. A strong `Sender` here would keep the actor's
    /// `Receiver` open for as long as the route exists, so dropping every
    /// `Device` handle would never stop the driver task — and since the entry is
    /// only pruned when the channel closes, nothing would ever remove it either.
    /// The device would go on reconnecting forever, invisible to its owner. A
    /// `WeakSender` doesn't hold the channel open, so the actor exits when its
    /// last real handle goes; its Registration guard then removes the route.
    cmd_tx: mpsc::WeakSender<Cmd>,
    port: u16,
    token: Arc<()>,
}

/// Removes only this actor's registration, even when its id was re-registered.
pub(crate) struct Registration {
    routes: Routes,
    id: String,
    token: Arc<()>,
}

impl Drop for Registration {
    fn drop(&mut self) {
        let mut routes = lock(&self.routes);
        if routes
            .get(&self.id)
            .is_some_and(|route| Arc::ptr_eq(&route.token, &self.token))
        {
            routes.remove(&self.id);
        }
    }
}

/// `id → route`. This is the reconnect fast-path: on a device announcement the
/// actor does **one** map lookup and wakes only that device — O(1), replacing an
/// O(N) per-device broadcast-subscribe-and-filter forwarder (which made the fleet
/// O(N²) and could drop the reconnect trigger under bus lag). Entries are
/// removed by the actor's registration guard on exit; wakes also prune dead routes.
type Routes = Arc<Mutex<BTreeMap<String, Route>>>;

/// Lock a discovery map, recovering from poisoning. Every critical section here is
/// a plain map operation that cannot leave the map half-updated, so a panic
/// elsewhere while the lock was held must not cascade into every later
/// `find` / wake on this shared handle.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Record a sighting, keeping `known` within `cap` entries: a *new* id at
/// capacity evicts the longest-silent one first.
fn remember(known: &Known, info: &DeviceInfo, cap: usize) {
    remember_at(known, info, cap, StdInstant::now());
}

/// [`remember`] with the sighting time supplied, so the eviction order is a plain
/// input rather than something a test has to wait for the clock to produce.
fn remember_at(known: &Known, info: &DeviceInfo, cap: usize, at: StdInstant) {
    let mut map = lock(known);
    if !map.contains_key(&info.id)
        && map.len() >= cap
        && let Some(oldest) = map
            .iter()
            .min_by_key(|(_, (_, at))| *at)
            .map(|(id, _)| id.clone())
    {
        map.remove(&oldest);
    }
    map.insert(info.id.clone(), (info.clone(), at));
}

/// Everything the actor pushes results out through, grouped so `run` and `settle`
/// pass one value instead of a long argument list: the announcement bus, the
/// `known` cache, and the reconnect routing registry.
struct Sinks {
    found_tx: broadcast::Sender<DeviceInfo>,
    known: Known,
    /// `known`'s capacity (see [`remember`]).
    max_known: usize,
    routes: Routes,
}

/// Control messages from a [`Discovery`] handle to its actor.
enum Ctrl {
    /// Shut the actor (and its reader tasks) down.
    Close,
}

#[inline]
fn now_since(base: TokioInstant) -> CoreInstant {
    CoreInstant::from_millis(base.elapsed().as_millis() as u64)
}

/// Keep only addresses worth stamping into a probe as "reply to me here": a real
/// unicast IPv4 on a LAN — not loopback, link-local (169.254/16), unspecified,
/// multicast or broadcast.
fn usable_sources(addrs: impl IntoIterator<Item = Ipv4Addr>) -> Vec<Ipv4Addr> {
    let mut out: Vec<Ipv4Addr> = addrs
        .into_iter()
        .filter(|ip| {
            !(ip.is_loopback()
                || ip.is_link_local()
                || ip.is_unspecified()
                || ip.is_multicast()
                || ip.is_broadcast())
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Best-effort local IPv4 sources for v3.5 probes: one per attached LAN.
///
/// The interface the kernel would route *out of* comes first: a connected but
/// never-written UDP socket reveals it without sending a byte (the target only
/// steers the route lookup, so it is an RFC 5737 documentation address — no third
/// party is named or contacted). It is neither always there (an isolated `IoT` LAN
/// has no default route) nor enough (devices often sit behind a second NIC), so
/// every operational, broadcast-capable, non-tunnel interface is added. Empty
/// means neither worked.
fn detect_local_ipv4s() -> Vec<Ipv4Addr> {
    let routed = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))
        .and_then(|sock| {
            sock.connect((Ipv4Addr::new(203, 0, 113, 1), 9))?;
            sock.local_addr()
        })
        .ok()
        .and_then(|addr| match addr.ip() {
            std::net::IpAddr::V4(v4) => Some(v4),
            std::net::IpAddr::V6(_) => None,
        });
    let ifaces = if_addrs::get_if_addrs().unwrap_or_default();
    select_sources(
        routed,
        ifaces.into_iter().filter_map(|i| match i.addr {
            if_addrs::IfAddr::V4(ref v4)
                if i.is_oper_up() && !i.is_p2p && v4.broadcast.is_some() =>
            {
                Some((v4.ip, v4.netmask))
            }
            _ => None,
        }),
    )
}

/// The routed address, then one `(address, netmask)` per further subnet. A subnet
/// is probed once however many addresses the host has on it (WiFi + Ethernet,
/// aliases): each extra probe would make every device there answer again.
fn select_sources(
    routed: Option<Ipv4Addr>,
    ifaces: impl IntoIterator<Item = (Ipv4Addr, Ipv4Addr)>,
) -> Vec<Ipv4Addr> {
    let masks: BTreeMap<Ipv4Addr, Ipv4Addr> = ifaces.into_iter().collect();
    let mut out = usable_sources(routed);
    for ip in usable_sources(masks.keys().copied()) {
        let mask = masks[&ip];
        if !out.iter().any(|kept| *kept & mask == ip & mask) {
            out.push(ip);
        }
    }
    out
}

/// The outbound probe side: which local addresses to probe from, and a socket
/// bound to each so its broadcast egresses that interface.
struct Prober {
    /// Carries untagged probes, and those of a source that would not bind.
    default_send: UdpSocket,
    by_source: BTreeMap<Ipv4Addr, UdpSocket>,
    sources: Vec<Ipv4Addr>,
    /// How to look the sources up again; `None` when the caller fixed them.
    detect: Option<Box<dyn Fn() -> Vec<Ipv4Addr> + Send>>,
    /// No probe of the last round could be sent (so the warning is logged once
    /// per outage, not once per round).
    send_failing: bool,
}

impl Prober {
    /// Bring sources and sockets up to date with the host's interfaces. Run before
    /// each round: a source frozen at startup goes stale on a DHCP renewal or WiFi
    /// switch, or is missing altogether when we start before the network does.
    fn refresh(&mut self, fsm: &mut DiscoveryFsm) {
        if let Some(detect) = &self.detect {
            let found = detect();
            if found != self.sources {
                log::debug!(
                    "discovery: probe sources changed: {:?} -> {found:?}",
                    self.sources
                );
                self.sources.clone_from(&found);
                fsm.set_local_ips(found);
            }
        }
        self.bind_sources(log::Level::Debug);
    }

    /// Bind a socket for every source lacking one and drop those of former sources.
    fn bind_sources(&mut self, on_error: log::Level) {
        let sources = &self.sources;
        self.by_source.retain(|ip, _| sources.contains(ip));
        for &ip in sources {
            if self.by_source.contains_key(&ip) {
                continue;
            }
            match bind_send_from(ip) {
                Ok(s) => {
                    self.by_source.insert(ip, s);
                }
                // A source we can't bind (interface gone) falls back to default.
                Err(e) => log::log!(on_error, "discovery: bind send from {ip} failed: {e}"),
            }
        }
    }

    /// Broadcast every queued probe, each from the socket of its tagged source.
    async fn send_queued(&mut self, fsm: &mut DiscoveryFsm) {
        let mut sent = false;
        let mut last_error = None;
        while let Some((bytes, port, source)) = fsm.poll_transmit() {
            let dst = SocketAddr::from((Ipv4Addr::BROADCAST, port));
            let sock = source
                .and_then(|s| self.by_source.get(&s))
                .unwrap_or(&self.default_send);
            match sock.send_to(&bytes, dst).await {
                Ok(_) => sent = true,
                Err(e) => {
                    log::debug!("discovery probe send to {dst} from {source:?} failed: {e}");
                    last_error = Some(e);
                }
            }
        }
        if sent {
            self.send_failing = false;
        } else if let Some(e) = last_error
            && !self.send_failing
        {
            self.send_failing = true;
            log::warn!(
                "discovery: no probe could be sent ({e}); devices that only answer probes \
                 will not be found until this recovers"
            );
        }
    }
}

/// Bind a UDP socket for **receiving** broadcasts on `port`, shareable with other
/// sockets/processes (`SO_REUSEADDR`, and `SO_REUSEPORT` on unix).
fn bind_recv(port: u16) -> std::io::Result<UdpSocket> {
    let sock = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    sock.set_reuse_address(true)?;
    #[cfg(unix)]
    sock.set_reuse_port(true)?;
    sock.set_broadcast(true)?;
    sock.set_nonblocking(true)?;
    sock.bind(&SocketAddr::from((Ipv4Addr::UNSPECIFIED, port)).into())?;
    UdpSocket::from_std(sock.into())
}

/// Bind an ephemeral UDP socket for **sending** broadcasts (`SO_BROADCAST`),
/// egressing from `src` (`UNSPECIFIED` = default route / any interface).
fn bind_send_from(src: Ipv4Addr) -> std::io::Result<UdpSocket> {
    let sock = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    sock.set_broadcast(true)?;
    sock.set_nonblocking(true)?;
    sock.bind(&SocketAddr::from((src, 0)).into())?;
    UdpSocket::from_std(sock.into())
}

/// The default send socket (any interface).
fn bind_send() -> std::io::Result<UdpSocket> {
    bind_send_from(Ipv4Addr::UNSPECIFIED)
}

/// Builder for a [`Discovery`]. Sensible defaults; nothing is required.
pub struct DiscoveryBuilder {
    ports: Vec<u16>,
    cache_ttl: StdDuration,
    broadcast_interval: StdDuration,
    broadcast_burst: Option<u32>,
    active: bool,
    local_ips: Vec<Ipv4Addr>,
    capacity: usize,
    require_source_match: bool,
    max_devices: usize,
}

impl Default for DiscoveryBuilder {
    fn default() -> Self {
        Self {
            ports: DEFAULT_PORTS.to_vec(),
            cache_ttl: StdDuration::from_secs(60),
            broadcast_interval: StdDuration::from_secs(6),
            // One round per on-demand scan (demand-driven, not a perpetual beat).
            // Raise via `probe_cadence` for a multi-round burst per scan.
            broadcast_burst: Some(1),
            active: true,
            local_ips: Vec::new(), // auto-detect
            // Found-device broadcast ring depth. Preallocated, but only *once* per
            // `Discovery` (shared app-wide, not per device), so a round default is
            // fine; tunable via `capacity()`.
            capacity: 256,
            require_source_match: true,
            max_devices: 16_384,
        }
    }
}

impl DiscoveryBuilder {
    /// Start a builder with defaults (ports 6666/6667/7000, 60 s dedup TTL, active
    /// probing **on demand** — one round per `find`/`scan`/failed-dial, not a
    /// perpetual beat).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Override the passive **receive** ports. Active probes are not affected: they
    /// always go to the standard 6666 / 6667 / 7000, because a custom port has no
    /// defined wire dialect to probe it with.
    #[must_use]
    pub fn ports(mut self, ports: impl Into<Vec<u16>>) -> Self {
        self.ports = ports.into();
        self
    }

    /// How long a device is remembered before a re-announcement counts as new.
    #[must_use]
    pub fn cache_ttl(mut self, ttl: StdDuration) -> Self {
        self.cache_ttl = ttl;
        self
    }

    /// Whether to actively broadcast probes (`true`, default) or only listen
    /// passively (`false`).
    #[must_use]
    pub fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    /// How many rounds one on-demand scan fires, and the delay between them.
    /// Default `Some(1)` — a single round per scan request. `Some(n)` spaces `n`
    /// rounds by `interval` (robustness against UDP loss). `None` makes a scan
    /// **perpetual** once triggered (the 0.3 always-on behavior) — an explicit
    /// opt-in that runs until the discovery is dropped, since there is no runtime
    /// stop; prefer a small `Some(n)` for a polite network. Repeated rounds
    /// require a positive interval; fractions of a millisecond round up.
    #[must_use]
    pub fn probe_cadence(mut self, interval: StdDuration, burst: Option<u32>) -> Self {
        self.broadcast_interval = interval;
        self.broadcast_burst = burst;
        self
    }

    /// Depth of the found-device broadcast bus (default 256) — how far a consumer of
    /// [`discovered`](Discovery::discovered) / [`scan`](Discovery::scan) may fall behind before
    /// it loses the oldest sightings (a `Lagged` skip). A `tokio::broadcast` ring
    /// preallocated once per `Discovery` (shared app-wide, not per device), so the
    /// cost is one-time; raise it if you enumerate very large fleets through a slow
    /// consumer.
    #[must_use]
    pub fn capacity(mut self, capacity: usize) -> Self {
        self.capacity = capacity;
        self
    }

    /// Whether to trust an announcement's self-reported `ip` only when it matches
    /// the datagram's source address (default `true`).
    ///
    /// Announcements are unauthenticated — the UDP keys are public — and a
    /// discovered address is where a device's connection gets redirected, so
    /// without this check any host on the LAN can relocate a device by forging one.
    /// A real device announces from its own address. Turn it off only for a
    /// topology that relays announcements from a different source; dropped
    /// announcements are logged (first at `warn`, then `debug`).
    #[must_use]
    pub fn require_source_match(mut self, on: bool) -> Self {
        self.require_source_match = on;
        self
    }

    /// Most devices remembered at once (default 16 384). Bounds the memory a flood
    /// of forged announcements can pin; a new device past the cap is ignored (the
    /// core) or evicts the longest-silent one (the `known` map).
    #[must_use]
    pub fn max_devices(mut self, max: usize) -> Self {
        self.max_devices = max.max(1);
        self
    }

    /// A local IPv4 stamped into v3.5 probes (so devices know where to reply).
    /// Fixes a single source. By default sources are auto-detected, one per attached
    /// LAN, and looked up again before each probe round.
    #[must_use]
    pub fn local_ip(mut self, ip: Ipv4Addr) -> Self {
        self.local_ips = vec![ip];
        self
    }

    /// Multiple local IPv4 sources — **one v3.5 probe per source**, each sent from
    /// a socket bound to that address, so a multi-homed host actively elicits
    /// devices across several subnets (the 0.3 `discovery_sources`, DESIGN Q6).
    #[must_use]
    pub fn local_ips(mut self, ips: impl Into<Vec<Ipv4Addr>>) -> Self {
        self.local_ips = ips.into();
        self
    }

    /// Bind the sockets and spawn the discovery actor. Must be called inside a
    /// tokio runtime. Fails if every requested port fails to bind or repeated
    /// probes have a zero interval. Positive fractions of a millisecond round up.
    pub fn build(self) -> Result<Discovery> {
        if self.broadcast_interval.is_zero()
            && self.broadcast_burst != Some(0)
            && self.broadcast_burst != Some(1)
        {
            return Err(TuyaError::Config(
                "repeated probes require a positive interval",
            ));
        }
        // Bind each requested port; tolerate individual failures (a port already
        // held elsewhere) as long as at least one succeeds.
        let mut recv_socks = Vec::new();
        for &port in &self.ports {
            match bind_recv(port) {
                Ok(s) => recv_socks.push(s),
                Err(e) => log::warn!("discovery: bind udp/{port} failed: {e}"),
            }
        }
        if recv_socks.is_empty() {
            return Err(TuyaError::Config("no discovery port could be bound"));
        }

        // Probe sources: the explicit list, else auto-detected (and re-detected
        // before each round, see `Prober::refresh`).
        let auto = self.local_ips.is_empty();
        let sources = if auto {
            let found = detect_local_ipv4s();
            if found.is_empty() && self.active {
                log::warn!(
                    "discovery: no local IPv4 source found; until one comes up, active v3.5 \
                     probes carry 0.0.0.0, which some firmware ignores"
                );
            }
            found
        } else {
            self.local_ips
        };
        let mut prober = Prober {
            default_send: bind_send().map_err(TuyaError::Io)?,
            by_source: BTreeMap::new(),
            sources: sources.clone(),
            detect: auto.then(|| Box::new(detect_local_ipv4s) as _),
            send_failing: false,
        };
        prober.bind_sources(log::Level::Warn);

        let core = CoreConfig {
            cache_ttl: crate::core_dur(self.cache_ttl),
            broadcast_interval: crate::core_dur(self.broadcast_interval),
            broadcast_burst: self.broadcast_burst,
            local_ips: sources,
            require_source_match: self.require_source_match,
            max_entries: self.max_devices,
        };

        let (found_tx, _) = broadcast::channel(self.capacity);
        // Depth 8: a small backlog of control ops (subscribe/scan/close) — these are
        // rare and the actor services them promptly, so a shallow queue suffices.
        let (ctrl_tx, ctrl_rx) = mpsc::channel(8);
        // Depth 1: a single pending "please probe" is all the coalescing needs —
        // extra requests while one is queued are redundant (try_send drops them).
        let (want_tx, want_rx) = mpsc::channel(1);
        let known: Known = Arc::new(Mutex::new(BTreeMap::new()));
        let routes: Routes = Arc::new(Mutex::new(BTreeMap::new()));

        let sinks = Sinks {
            found_tx: found_tx.clone(),
            known: known.clone(),
            max_known: self.max_devices,
            routes: routes.clone(),
        };
        let (done_tx, done) = watch::channel(());
        let active = self.active;
        tokio::spawn(async move {
            let _done = done_tx;
            run(core, recv_socks, active, ctrl_rx, want_rx, prober, sinks).await;
        });

        Ok(Discovery {
            ctrl_tx,
            done,
            want_tx,
            found_tx,
            known,
            routes,
        })
    }
}

/// A handle to the LAN-discovery driver task. Cheap to clone; all clones share the
/// one underlying UDP listener.
#[derive(Clone)]
pub struct Discovery {
    ctrl_tx: mpsc::Sender<Ctrl>,
    done: watch::Receiver<()>,
    /// Demand signal for an on-demand active probe. Sent by `find`/`scan` and by a
    /// device that just failed to dial; the actor batch-drains these and emits at
    /// most one probe round per drain (single-flight). Non-blocking `try_send`, so
    /// a full channel simply means a probe is already pending — the ideal coalesce.
    want_tx: mpsc::Sender<()>,
    found_tx: broadcast::Sender<DeviceInfo>,
    known: Known,
    routes: Routes,
}

impl Discovery {
    /// Start a builder.
    #[must_use]
    pub fn builder() -> DiscoveryBuilder {
        DiscoveryBuilder::new()
    }

    /// Bind and start discovery with all defaults.
    pub fn new() -> Result<Self> {
        DiscoveryBuilder::new().build()
    }

    /// A lossless stream of device announcements (each new or changed device).
    #[must_use]
    pub fn discovered(&self) -> Discovered {
        Discovered {
            stream: tokio_stream::wrappers::BroadcastStream::new(self.found_tx.subscribe()),
        }
    }

    /// Request one on-demand active probe round. Non-blocking and coalescing: if a
    /// probe is already pending the request is dropped (the pending one covers it),
    /// so N callers at once yield **one** broadcast. A no-op if the discovery was
    /// built `active(false)`. This is the single explicit active trigger; there is
    /// no perpetual beat.
    pub fn request_scan(&self) {
        let _ = self.want_tx.try_send(());
    }

    /// Fire an active scan and collect every device seen during `window` (deduped
    /// by id). The standalone enumerate — "list the Tuya devices on my LAN" — that
    /// needs no [`Device`](crate::Device). `window` is caller-chosen (no library
    /// cadence). Combines the active-probe replies with ongoing passive traffic.
    ///
    /// Every device heard during the window is listed, already known or not; one
    /// that stays silent is not. For everything heard so far, see
    /// [`known`](Self::known).
    pub async fn scan(&self, window: StdDuration) -> Vec<DeviceInfo> {
        let since = StdInstant::now();
        self.request_scan();
        self.heard_since(since, window).await
    }

    /// Register a device's actor so the discovery loop can wake it directly (O(1))
    /// when that id announces — the reconnect fast-path replacing a per-device
    /// broadcast forwarder. `port` rebuilds `ip:port` from an announced IP. The
    /// returned guard removes the entry when the actor exits.
    ///
    /// **Last-wins** upsert (mirrors the 0.3 bridge's same-id defense): a second
    /// device registered under an id supersedes the first's route (the displaced
    /// one falls back to plain backoff). A collision is almost always a
    /// misconfiguration, so it is logged — but only against a *live* device: a
    /// dropped one's actor may still be exiting, and replacing its route is
    /// an ordinary re-add, not a collision.
    pub(crate) fn register(
        &self,
        id: String,
        cmd_tx: mpsc::Sender<Cmd>,
        port: u16,
    ) -> Registration {
        let token = Arc::new(());
        let route = Route {
            // Downgraded so the registry never keeps a device alive — see `Route`.
            cmd_tx: cmd_tx.downgrade(),
            port,
            token: token.clone(),
        };
        if register_route(&self.routes, id.clone(), route) {
            log::warn!("discovery: device id {id} re-registered; superseding previous route");
        }
        Registration {
            routes: self.routes.clone(),
            id,
            token,
        }
    }

    /// Resolve a device by id. Returns immediately if it is in the cache (kept
    /// current by passive re-announcements for a present device; a stale entry for
    /// a departed device is harmless — a connect to it just fails and recovers).
    /// On a miss it fires one on-demand probe and awaits the next announcement, up
    /// to `timeout`.
    pub async fn find(&self, device_id: &str, timeout: StdDuration) -> Result<DeviceInfo> {
        // Subscribe *before* checking the cache: if the device announces in the
        // gap between the cache miss and awaiting the stream, the subscription
        // still catches it — no lost-wakeup.
        let mut stream = self.discovered();
        if let Some(info) = self.get(device_id) {
            return Ok(info);
        }
        // Miss: elicit it with one probe (coalesced), then wait.
        self.request_scan();
        let wait = async {
            loop {
                match stream.recv().await {
                    Ok(info) if info.id == device_id => return Ok(info),
                    Ok(_) => {}
                    Err(e) => return Err(e),
                }
            }
        };
        match tokio::time::timeout(timeout, wait).await {
            Ok(r) => r,
            Err(_) => Err(TuyaError::Timeout),
        }
    }

    /// The most recently cached announcement for one device, if known.
    /// Does not wait or request a probe; a stale address recovers through the
    /// device's normal reconnect and discovery path.
    #[must_use]
    pub fn get(&self, device_id: &str) -> Option<DeviceInfo> {
        lock(&self.known)
            .get(device_id)
            .map(|(info, _)| info.clone())
    }

    /// A snapshot of every device discovered so far (id → info). Not time-filtered;
    /// pair with [`last_seen`](Self::last_seen) to drop long-silent devices at your
    /// own threshold. Bounded by
    /// [`max_devices`](DiscoveryBuilder::max_devices).
    #[must_use]
    pub fn known(&self) -> Vec<DeviceInfo> {
        lock(&self.known)
            .values()
            .map(|(info, _)| info.clone())
            .collect()
    }

    /// How long ago `device_id` was last announced, or `None` if never seen.
    ///
    /// Exposes the raw fact so the caller decides what "too stale" means — a
    /// resolved address (from [`find`](Self::find) or a linked device) is only a
    /// hint. Entries never expire by age, so a device that went offline keeps its
    /// last address until [`max_devices`](DiscoveryBuilder::max_devices) is reached
    /// and it is the longest-silent one. Pair this with [`known`](Self::known) to filter
    /// out long-silent devices at your own threshold.
    #[must_use]
    pub fn last_seen(&self, device_id: &str) -> Option<StdDuration> {
        lock(&self.known).get(device_id).map(|(_, at)| at.elapsed())
    }

    /// Collect every distinct device heard during a `window`, already known or not
    /// (deduped by id, latest announcement wins). [`scan`](Self::scan) without the
    /// active probe. Returns early if discovery is closed.
    pub async fn discover_for(&self, window: StdDuration) -> Vec<DeviceInfo> {
        self.heard_since(StdInstant::now(), window).await
    }

    /// Wait out `window`, then list what was heard at or after `since`.
    ///
    /// Read from the `known` map, not the announcement bus: the bus carries only
    /// new or changed devices, so a device discovery already knew would be missing
    /// from every scan, and a lagging subscriber would lose more.
    async fn heard_since(&self, since: StdInstant, window: StdDuration) -> Vec<DeviceInfo> {
        let mut done = self.done.clone();
        // Nothing is ever sent on `done`; it resolves when the actor is gone.
        let _ = tokio::time::timeout(window, done.changed()).await;
        lock(&self.known)
            .values()
            .filter(|(_, at)| *at >= since)
            .map(|(info, _)| info.clone())
            .collect()
    }

    /// Stop the discovery task and wait for its readers to exit. Idempotent.
    pub async fn close(&self) {
        let _ = self.ctrl_tx.send(Ctrl::Close).await;
        let mut done = self.done.clone();
        while done.changed().await.is_ok() {}
    }
}

/// A stream of [`DeviceInfo`] announcements (README `.next().await` idiom); also
/// offers an explicit [`recv`](Self::recv). Bus-lag gaps are skipped.
pub struct Discovered {
    stream: tokio_stream::wrappers::BroadcastStream<DeviceInfo>,
}

impl Discovered {
    /// Await the next announcement; errors with [`TuyaError::Closed`] once
    /// discovery stops.
    pub async fn recv(&mut self) -> Result<DeviceInfo> {
        use tokio_stream::StreamExt as _;
        loop {
            match self.stream.next().await {
                Some(Ok(info)) => return Ok(info),
                Some(Err(_lagged)) => {}
                None => return Err(TuyaError::Closed),
            }
        }
    }
}

impl tokio_stream::Stream for Discovered {
    type Item = DeviceInfo;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<DeviceInfo>> {
        use std::task::Poll;
        loop {
            match std::pin::Pin::new(&mut self.stream).poll_next(cx) {
                Poll::Ready(Some(Ok(info))) => return Poll::Ready(Some(info)),
                Poll::Ready(Some(Err(_lagged))) => continue,
                Poll::Ready(None) => return Poll::Ready(None),
                Poll::Pending => return Poll::Pending,
            }
        }
    }
}

/// Largest datagram worth decoding. Announcements run a few hundred bytes.
const MAX_ANNOUNCEMENT: usize = 8192;

/// Forward every datagram on `sock` until the actor is gone.
///
/// A receive error never ends the loop: it reports a passing condition (the
/// network went down, an ICMP error), while stopping would leave this port deaf
/// for the life of the `Discovery` with nothing visibly wrong. Nor does it need a
/// delay: reading the error clears it, so the next receive waits for data again.
async fn read_datagrams(sock: UdpSocket, tx: mpsc::Sender<(Vec<u8>, std::net::IpAddr)>) {
    // Room for any UDP datagram: one that overruns the buffer is an error on
    // Windows, which anyone on the LAN could then provoke.
    let mut buf = vec![0u8; usize::from(u16::MAX)];
    let mut failing = false;
    loop {
        match sock.recv_from(&mut buf).await {
            Ok((n, from)) => {
                failing = false;
                if n <= MAX_ANNOUNCEMENT && tx.send((buf[..n].to_vec(), from.ip())).await.is_err() {
                    break; // actor gone
                }
            }
            Err(e) => {
                // Loud once per outage, then quiet.
                if failing {
                    log::debug!("discovery recv error: {e}");
                } else {
                    failing = true;
                    log::warn!("discovery recv error, still listening: {e}");
                }
                // Stay cancellable whatever the socket does.
                tokio::task::yield_now().await;
            }
        }
    }
}

/// The discovery actor: reader tasks funnel datagrams into `dgram_rx`, and this
/// loop drives the FSM and the outbound broadcast socket.
async fn run(
    core: CoreConfig,
    recv_socks: Vec<UdpSocket>,
    active: bool,
    mut ctrl_rx: mpsc::Receiver<Ctrl>,
    mut want_rx: mpsc::Receiver<()>,
    mut prober: Prober,
    sinks: Sinks,
) {
    let mut fsm = DiscoveryFsm::new(core);
    let mut rng = rand::make_rng::<StdRng>();
    let base = TokioInstant::now();

    // One reader task per socket → a single datagram channel. Depth 256 bounds the
    // inbound-announce backlog before a reader backpressures (a whole fleet
    // announcing at once); the actor drains it promptly, so it rarely fills.
    let (dgram_tx, mut dgram_rx) = mpsc::channel::<(Vec<u8>, std::net::IpAddr)>(256);
    let mut readers = JoinSet::new();
    for sock in recv_socks {
        let tx = dgram_tx.clone();
        readers.spawn(read_datagrams(sock, tx));
    }
    drop(dgram_tx); // only the reader tasks keep the sender alive

    // No perpetual scan: discovery starts passive. Active probes are on-demand,
    // driven by `want_rx` (find/scan, or a device that failed to dial), and
    // batch-coalesced below — one probe round per drained burst (single-flight).
    settle(&mut fsm, &mut prober, &sinks).await;

    let mut warned_drop = false;
    let mut receiving = true;
    let mut wants_open = true;
    loop {
        let deadline = fsm
            .poll_timeout()
            .map(|d| base + StdDuration::from_millis(d.as_millis()));

        tokio::select! {
            dgram = dgram_rx.recv(), if receiving => match dgram {
                Some((data, from)) => {
                    let dropped_before = fsm.rejected();
                    fsm.handle_input(Input::Datagram { data: &data, from }, now_since(base), &mut rng);
                    if fsm.rejected() != dropped_before {
                        // A well-formed announcement the policy refused: its ip did
                        // not match its source (spoof/relay), or the cache is full.
                        // Loud once, then quiet — a flood must not become a log flood.
                        if warned_drop {
                            log::debug!("discovery: dropped an announcement from {from}");
                        } else {
                            warned_drop = true;
                            log::warn!(
                                "discovery: dropped an announcement from {from} (its ip does not \
                                 match its source, or the device cache is full); further drops \
                                 are logged at debug"
                            );
                        }
                    }
                }
                None => receiving = false,
            },
            // Demand-driven active probe. Drain the whole burst so N simultaneous
            // requests collapse to one `StartScan` (single-flight). `active(false)`
            // discovery ignores the demand (passive only).
            want = want_rx.recv(), if wants_open => match want {
                Some(()) => {
                    while want_rx.try_recv().is_ok() {} // coalesce the burst
                    if active {
                        // Fire one round now (the burst config decides how many);
                        // StartScan arms `next_broadcast = now`, the timer arm emits.
                        fsm.handle_input(Input::StartScan, now_since(base), &mut rng);
                    }
                }
                None => wants_open = false,
            },
            ctrl = ctrl_rx.recv() => match ctrl {
                Some(Ctrl::Close) | None => {
                    readers.shutdown().await;
                    return;
                }
            },
            _ = tokio::time::sleep_until(deadline.unwrap_or_else(TokioInstant::now)), if deadline.is_some() => {
                prober.refresh(&mut fsm);
                fsm.handle_timeout(now_since(base), &mut rng);
            }
        }

        settle(&mut fsm, &mut prober, &sinks).await;
    }
}

/// Push out probes (each from the socket bound to its tagged source) and process
/// events. `Found` updates the `known` map, fans out to the announcement bus, and
/// wakes a registered device at its **new** address; `Seen` is a same-IP liveness
/// tick that wakes a registered device at the address discovery already holds for
/// it (①). Both wakes are O(1) targeted `try_send`s — never blocking, never a
/// broadcast fan-out.
async fn settle(fsm: &mut DiscoveryFsm, prober: &mut Prober, sinks: &Sinks) {
    prober.send_queued(fsm).await;
    while let Some(ev) = fsm.poll_event() {
        match ev {
            Event::Found(info) => {
                remember(&sinks.known, &info, sinks.max_known);
                // Changed/new: wake the registered device at its announced
                // address, and tell it what the announcement said it speaks.
                route_wake(
                    &sinks.routes,
                    &info.id,
                    Some(&info.ip.to_string()),
                    info.version,
                );
                let _ = sinks.found_tx.send(info);
            }
            // Same-IP re-announcement. Wake with the address discovery already
            // holds rather than a bare "redial whatever you have": `Seen` means
            // the announcement *matched* the cache, so the cached address is by
            // definition the device's current one — passing it can never be
            // wrong, and it is the only thing that can relocate a device
            // registered *after* the cache entry was made. Such a device may be
            // parked on a placeholder address with no way off it: `Found` (the
            // only other carrier of an address) will not fire again while the
            // device keeps announcing, because every announcement refreshes the
            // cache entry and so the TTL never expires.
            Event::Seen(id) => {
                let announced = lock(&sinks.known).get_mut(&id).map(|(info, at)| {
                    *at = StdInstant::now();
                    (info.ip.to_string(), info.version)
                });
                let (ip, version) = match announced {
                    Some((ip, version)) => (Some(ip), version),
                    None => (None, None),
                };
                route_wake(&sinks.routes, &id, ip.as_deref(), version);
            }
        }
    }
}

/// Upsert `id`'s route, returning whether it displaced a route whose device is
/// still alive. A displaced route that no longer upgrades belongs to a device
/// its owner already dropped (it just hasn't been woken, and so pruned, yet).
fn register_route(routes: &Routes, id: String, route: Route) -> bool {
    lock(routes)
        .insert(id, route)
        .is_some_and(|prev| prev.cmd_tx.upgrade().is_some())
}

/// Wake the device registered under `id`, if any: a non-blocking `try_send` of
/// `ConnectNow`, carrying `ip` (joined to the registered port) when the address
/// may have changed, and `version` when the announcement declared one. A closed
/// channel means the actor is gone → prune the route; a full channel means it's
/// busy → drop this wake (another announcement follows).
///
/// The version matters as much as the address for a device configured
/// `Version::Auto`: the core never probes, so an unresolved device speaks v3.3
/// at everything, and a v3.4 device accepts that TCP connection before hanging up
/// on the first frame that skipped its handshake.
fn route_wake(routes: &Routes, id: &str, ip: Option<&str>, version: Option<Version>) {
    use tokio::sync::mpsc::error::TrySendError;
    let mut map = lock(routes);
    let Some(route) = map.get(id) else { return };
    let addr = ip.map(|ip| join_host_port(ip, route.port));
    // A weak sender that won't upgrade means every real handle is gone: the
    // device was dropped by its owner and its actor has stopped. Prune.
    let Some(cmd_tx) = route.cmd_tx.upgrade() else {
        map.remove(id);
        return;
    };
    match cmd_tx.try_send(Cmd::ConnectNow { addr, version }) {
        Ok(()) | Err(TrySendError::Full(_)) => {}
        Err(TrySendError::Closed(_)) => {
            map.remove(id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(id: &str) -> DeviceInfo {
        DeviceInfo {
            id: id.to_string(),
            ip: "192.168.0.9".parse().unwrap(),
            version: None,
            product_key: None,
        }
    }

    fn config() -> CoreConfig {
        CoreConfig {
            cache_ttl: rustuya_core::time::Duration::from_secs(60),
            broadcast_interval: rustuya_core::time::Duration::from_secs(6),
            broadcast_burst: Some(1),
            local_ips: Vec::new(),
            require_source_match: true,
            max_entries: 8,
        }
    }

    fn sinks() -> Sinks {
        let (found_tx, _) = broadcast::channel(8);
        Sinks {
            found_tx,
            known: Arc::new(Mutex::new(BTreeMap::new())),
            max_known: 8,
            routes: Arc::new(Mutex::new(BTreeMap::new())),
        }
    }

    fn prober() -> Prober {
        Prober {
            default_send: bind_send_from(Ipv4Addr::LOCALHOST).unwrap(),
            by_source: BTreeMap::new(),
            sources: Vec::new(),
            detect: None,
            send_failing: false,
        }
    }

    /// Run one probe round and return the source each v3.5 probe is tagged with.
    fn round_sources(p: &mut Prober, fsm: &mut DiscoveryFsm) -> Vec<Option<Ipv4Addr>> {
        let mut rng = rand::make_rng::<StdRng>();
        let t0 = CoreInstant::from_millis(0);
        fsm.handle_input(Input::StartScan, t0, &mut rng);
        p.refresh(fsm);
        fsm.handle_timeout(t0, &mut rng);
        std::iter::from_fn(|| fsm.poll_transmit())
            .filter(|(_, port, _)| *port == 7000)
            .map(|(_, _, source)| source)
            .collect()
    }

    /// A host that starts before its network, then moves to another address, is
    /// probed from where it is now, not from where it was at build time.
    #[tokio::test]
    async fn auto_detected_sources_follow_the_host() {
        let (a, b) = (Ipv4Addr::LOCALHOST, Ipv4Addr::new(127, 0, 0, 2));
        let host = Arc::new(Mutex::new(Vec::new()));
        let view = host.clone();
        let mut p = prober();
        p.detect = Some(Box::new(move || lock(&view).clone()));
        let mut fsm = DiscoveryFsm::new(config());

        assert_eq!(round_sources(&mut p, &mut fsm), [None], "no network yet");
        *lock(&host) = vec![a];
        assert_eq!(round_sources(&mut p, &mut fsm), [Some(a)]);
        *lock(&host) = vec![b];
        assert_eq!(round_sources(&mut p, &mut fsm), [Some(b)]);
        assert_eq!(p.by_source.keys().collect::<Vec<_>>(), [&b]);
    }

    #[test]
    fn every_lan_is_probed_once_with_the_routed_address_first() {
        let ip = |a, b, c, d| Ipv4Addr::new(a, b, c, d);
        let m24 = ip(255, 255, 255, 0);
        let ifaces = [
            (ip(127, 0, 0, 1), ip(255, 0, 0, 0)),
            (ip(10, 0, 5, 2), m24),     // a second LAN
            (ip(192, 168, 1, 10), m24), // same LAN as the routed address
            (ip(192, 168, 1, 20), m24), // the routed address
        ];
        assert_eq!(
            select_sources(Some(ip(192, 168, 1, 20)), ifaces),
            [ip(192, 168, 1, 20), ip(10, 0, 5, 2)]
        );
        // No default route: each LAN is still covered.
        assert_eq!(
            select_sources(None, ifaces),
            [ip(10, 0, 5, 2), ip(192, 168, 1, 10)]
        );
        // The routed address counts even if its interface was not listed.
        assert_eq!(
            select_sources(Some(ip(172, 17, 0, 2)), []),
            [ip(172, 17, 0, 2)]
        );
    }

    #[tokio::test]
    async fn a_round_that_sends_nothing_is_noticed_and_recovers() {
        let mut p = prober();
        let mut fsm = DiscoveryFsm::new(config());
        let mut rng = rand::make_rng::<StdRng>();
        let t0 = CoreInstant::from_millis(0);
        // Without SO_BROADCAST the OS refuses a broadcast destination.
        p.default_send = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        fsm.handle_input(Input::StartScan, t0, &mut rng);
        fsm.handle_timeout(t0, &mut rng);
        p.send_queued(&mut fsm).await;
        assert!(p.send_failing);
        p.send_queued(&mut fsm).await;
        assert!(p.send_failing, "an empty queue is not a recovery");
        p.default_send.set_broadcast(true).unwrap();
        fsm.handle_input(Input::StartScan, t0, &mut rng);
        fsm.handle_timeout(t0, &mut rng);
        p.send_queued(&mut fsm).await;
        assert!(!p.send_failing);
    }

    /// A receive error must not leave the port deaf. The error is a real one: an
    /// ICMP port-unreachable, which Linux reports on a connected UDP socket.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_receive_error_does_not_stop_the_reader() {
        let sock = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let addr = sock.local_addr().unwrap();
        let peer = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let peer_addr = peer.local_addr().unwrap();
        drop(peer);
        sock.connect(peer_addr).await.unwrap();
        sock.send(b"nobody listens").await.unwrap(); // leaves ECONNREFUSED pending
        let peer = std::net::UdpSocket::bind(peer_addr).unwrap();
        peer.send_to(b"after the error", addr).unwrap();

        let (tx, mut rx) = mpsc::channel(1);
        let reader = tokio::spawn(read_datagrams(sock, tx));
        let got = tokio::time::timeout(StdDuration::from_secs(5), rx.recv()).await;
        let (data, _) = got.expect("reader is alive").expect("reader did not exit");
        assert_eq!(data, b"after the error");
        reader.abort();
    }

    #[tokio::test]
    async fn closed_inputs_wait_without_self_waking_and_still_accept_close() {
        use std::future::Future;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::task::{Context, Wake, Waker};

        struct WakeCount(AtomicUsize);
        impl Wake for WakeCount {
            fn wake(self: Arc<Self>) {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }
        let count = Arc::new(WakeCount(AtomicUsize::new(0)));
        let waker = Waker::from(count.clone());
        let mut cx = Context::from_waker(&waker);
        let (ctrl_tx, ctrl_rx) = mpsc::channel(1);
        let (want_tx, want_rx) = mpsc::channel(1);
        drop(want_tx);
        // No readers closes the datagram input as well.
        let driver = run(
            config(),
            Vec::new(),
            false,
            ctrl_rx,
            want_rx,
            prober(),
            sinks(),
        );
        tokio::pin!(driver);
        assert!(driver.as_mut().poll(&mut cx).is_pending());
        assert_eq!(count.0.load(Ordering::Relaxed), 0);
        ctrl_tx.send(Ctrl::Close).await.unwrap();
        driver.await;
    }

    #[tokio::test]
    async fn unchanged_announcements_refresh_last_seen_and_eviction_order() {
        let sinks = sinks();
        let old = StdInstant::now() - StdDuration::from_secs(10);
        let mut info = info("live");
        info.ip = Ipv4Addr::LOCALHOST.into();
        remember_at(&sinks.known, &info, 2, old);
        remember_at(
            &sinks.known,
            &self::info("silent"),
            2,
            old + StdDuration::from_secs(1),
        );
        let data = br#"{"gwId":"live","ip":"127.0.0.1","version":"3.3"}"#;
        let mut fsm = DiscoveryFsm::new(config());
        let mut rng = rand::make_rng::<StdRng>();
        let input = || Input::Datagram {
            data,
            from: Ipv4Addr::LOCALHOST.into(),
        };
        fsm.handle_input(input(), CoreInstant::from_millis(0), &mut rng);
        // Discard Found: the stale timestamp above represents that first sighting.
        assert!(matches!(fsm.poll_event(), Some(Event::Found(_))));
        let before = StdInstant::now();
        fsm.handle_input(input(), CoreInstant::from_millis(1), &mut rng);
        settle(&mut fsm, &mut prober(), &sinks).await;
        assert!(lock(&sinks.known)["live"].1 >= before);
        remember(&sinks.known, &self::info("new"), 2);
        assert!(lock(&sinks.known).contains_key("live"));
        assert!(!lock(&sinks.known).contains_key("silent"));
    }

    #[tokio::test]
    async fn registration_drop_removes_only_its_own_route() {
        let disco = Discovery::builder()
            .ports(vec![0])
            .active(false)
            .build()
            .unwrap();
        let (first, _rx1) = mpsc::channel(1);
        let (second, _rx2) = mpsc::channel(1);
        let old = disco.register("dev".into(), first, 6668);
        let new = disco.register("dev".into(), second, 6668);
        drop(old);
        assert_eq!(lock(&disco.routes).len(), 1);
        drop(new);
        assert!(lock(&disco.routes).is_empty());
        disco.close().await;
    }

    #[tokio::test]
    async fn device_exit_removes_route_without_another_announcement() {
        let disco = Discovery::builder()
            .ports(vec![0])
            .active(false)
            .build()
            .unwrap();
        let dev = crate::Device::builder("dev", b"0123456789abcdef".to_vec())
            .address("127.0.0.1")
            .port(1)
            .rediscover(&disco)
            .connect()
            .unwrap();
        assert_eq!(lock(&disco.routes).len(), 1);
        dev.close().await;
        assert!(lock(&disco.routes).is_empty());
        disco.close().await;
    }

    #[tokio::test]
    async fn stopping_driver_releases_reader_socket_before_returning() {
        let sock = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let addr = sock.local_addr().unwrap();
        let (ctrl_tx, ctrl_rx) = mpsc::channel(1);
        let (_want_tx, want_rx) = mpsc::channel(1);
        ctrl_tx.send(Ctrl::Close).await.unwrap();
        run(
            config(),
            vec![sock],
            false,
            ctrl_rx,
            want_rx,
            prober(),
            sinks(),
        )
        .await;
        let _rebound = std::net::UdpSocket::bind(addr).unwrap();
    }

    #[tokio::test]
    async fn close_waits_for_readers_and_is_idempotent() {
        let disco = Discovery::builder()
            .ports(vec![0])
            .active(false)
            .build()
            .unwrap();
        let other = disco.clone();
        tokio::join!(disco.close(), other.close());
        assert!(disco.done.has_changed().is_err());
        disco.close().await;
        assert!(disco.ctrl_tx.is_closed());
    }

    #[test]
    fn repeated_probes_reject_zero_interval_before_binding() {
        for burst in [Some(2), None] {
            assert!(matches!(
                Discovery::builder()
                    .probe_cadence(StdDuration::ZERO, burst)
                    .build(),
                Err(TuyaError::Config(
                    "repeated probes require a positive interval"
                ))
            ));
        }
    }

    /// `known` never grows past its cap, and what makes room is the entry that has
    /// been silent longest — a live device that keeps announcing is never the one
    /// evicted by a flood of new ids.
    #[test]
    fn known_is_bounded_and_evicts_the_longest_silent() {
        let known: Known = Arc::new(Mutex::new(BTreeMap::new()));
        let t0 = StdInstant::now();
        let at = |ms| t0 + StdDuration::from_millis(ms);
        remember_at(&known, &info("old"), 3, at(1));
        remember_at(&known, &info("mid"), 3, at(2));
        remember_at(&known, &info("live"), 3, at(3));
        // Refreshing `old` makes `mid` the longest-silent.
        remember_at(&known, &info("old"), 3, at(4));
        remember_at(&known, &info("new"), 3, at(5));

        let map = lock(&known);
        assert_eq!(map.len(), 3, "the cap holds");
        assert!(!map.contains_key("mid"), "the longest-silent entry went");
        assert!(map.contains_key("old") && map.contains_key("live") && map.contains_key("new"));
    }

    /// A panic while a discovery map is locked must not turn every later access
    /// on the shared handle into a panic of its own.
    #[test]
    fn a_poisoned_map_is_still_usable() {
        let known: Known = Arc::new(Mutex::new(BTreeMap::new()));
        let k = Arc::clone(&known);
        let _ = std::thread::spawn(move || {
            let _guard = k.lock().unwrap();
            panic!("poison the lock");
        })
        .join();
        assert!(known.is_poisoned());

        remember(&known, &info("dev"), 8);
        assert!(lock(&known).contains_key("dev"));
    }

    #[test]
    fn probe_sources_are_real_lan_unicast_only() {
        let ip = |a, b, c, d| Ipv4Addr::new(a, b, c, d);
        let got = usable_sources([
            ip(127, 0, 0, 1),       // loopback
            ip(169, 254, 3, 4),     // link-local
            ip(0, 0, 0, 0),         // unspecified
            ip(224, 0, 0, 1),       // multicast
            ip(255, 255, 255, 255), // broadcast
            ip(192, 168, 1, 10),
            ip(10, 0, 0, 5),
            ip(192, 168, 1, 10), // duplicate
        ]);
        assert_eq!(got, vec![ip(10, 0, 0, 5), ip(192, 168, 1, 10)]);
    }

    /// The registry must not accumulate an entry per departed device: once the
    /// owner drops its `Device`, the weak route stops upgrading and the first
    /// wake that reaches it prunes it.
    ///
    /// A unit test because nothing public enumerates the registry — from the
    /// outside the prune is unobservable, so an integration test could only
    /// assert that waking a dead route does not panic, which is not the claim.
    #[test]
    fn a_wake_prunes_the_route_of_a_departed_device() {
        let routes: Routes = Arc::new(Mutex::new(BTreeMap::new()));
        let (cmd_tx, mut cmd_rx) = mpsc::channel::<Cmd>(4);
        lock(&routes).insert(
            "dev".to_string(),
            Route {
                cmd_tx: cmd_tx.downgrade(),
                port: 6668,
                token: Arc::new(()),
            },
        );

        // While the device is alive the wake is delivered — carrying the announced
        // IP rejoined to the registered port — and the route stays.
        route_wake(&routes, "dev", Some("192.168.1.5"), None);
        assert!(
            matches!(
                cmd_rx.try_recv(),
                Ok(Cmd::ConnectNow { addr: Some(a), .. }) if a == "192.168.1.5:6668"
            ),
            "a live route should have been woken at the announced address"
        );
        assert_eq!(lock(&routes).len(), 1, "a live route must survive its wake");

        // The owner releases the device: no strong sender left to upgrade to.
        drop(cmd_tx);
        route_wake(&routes, "dev", None, None);
        assert!(
            lock(&routes).is_empty(),
            "the route of a departed device must be pruned by the wake that finds it dead"
        );

        // And waking an id that is no longer registered is a no-op, not a panic —
        // every later announcement for that device takes this path.
        route_wake(&routes, "dev", Some("192.168.1.5"), None);
    }

    /// Re-registering an id is a collision only while the previous device is
    /// still alive. A dropped device's route lingers until a wake prunes it, so
    /// a remove-then-re-add (or a clear-then-re-add) replaces a dead route —
    /// which must not be reported as a superseded one.
    #[test]
    fn re_registering_over_a_dropped_device_is_not_a_collision() {
        let routes: Routes = Arc::new(Mutex::new(BTreeMap::new()));
        let route = |tx: &mpsc::Sender<Cmd>| Route {
            cmd_tx: tx.downgrade(),
            port: 6668,
            token: Arc::new(()),
        };
        let (first, _rx1) = mpsc::channel::<Cmd>(4);
        let (second, _rx2) = mpsc::channel::<Cmd>(4);
        let (third, _rx3) = mpsc::channel::<Cmd>(4);

        assert!(!register_route(&routes, "dev".into(), route(&first)));
        assert!(
            register_route(&routes, "dev".into(), route(&second)),
            "displacing a live device's route is a real collision"
        );

        // The owner drops the device; no wake has pruned its route yet.
        drop(second);
        assert!(
            !register_route(&routes, "dev".into(), route(&third)),
            "replacing a dropped device's lingering route is not a collision"
        );
        assert_eq!(lock(&routes).len(), 1);
    }
}
