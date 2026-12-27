# Changelog

All notable changes to this project are documented in this file, curated by
hand. This file is the single source of truth: the GitHub Release notes for
each tag are the matching `## [version]` section extracted from here.

## [Unreleased]

## [0.4.8-rc.3] — 2026-12-27

### Fixed

- A v3.4/v3.5 device back from a long outage could wait about a minute after one
  failed handshake, because the dials that failed while it was off had already
  grown the backoff. Failed handshakes now back off on their own count, starting
  at the base delay; a device that keeps rejecting them still escalates to the
  maximum.

## [0.4.8-rc.2] — 2026-12-27

### Added

- Core: `Discovery::set_local_ips()` and
  `Device::is_backing_off_failed_handshake()`, for drivers.

### Changed

- Discovery probes every attached LAN by default, not only the one behind the
  default route: one v3.5 probe per subnet, so probe-only devices on a second NIC
  are found without `local_ips()`.
- An announcement no longer cuts short the reconnect backoff after a failed
  v3.4/v3.5 handshake, unless it brings a new address. A device with a wrong local
  key was renegotiated on every announcement, and repeated failed negotiations are
  reported to lock up some devices until they are power-cycled. A failed dial or a
  lost link is still redialed at once, as is an explicit `connect_now()`.

### Fixed

- `Discovery::scan()` and `discover_for()` left out devices discovery already
  knew, so on a long-lived `Discovery` a repeated scan came back empty. They now
  list every device heard during the window.
- Auto-detected probe source addresses were fixed at build time and went stale
  after a DHCP renewal or network switch, or stayed missing when started before
  the network. They are looked up again before each probe round.
- A UDP receive error stopped discovery listening on that port for good; it now
  keeps listening and logs a warning. A probe round in which nothing could be sent
  is also logged as a warning instead of at debug.

## [0.4.8-rc.1] — 2026-12-22

### Changed

- Internal hardening, no behavior change: invariants that `expect()` asserted
  from a distance are now proved by the compiler (`split_first_chunk` in the
  v3.4/v3.5 handshake and 6699 frame parsing, a total `socket_ready`, the dial
  address bound at its check). Short or malformed input still yields the same
  `Truncated` / `InvalidPayload` errors.
- Workspace lint `clippy::unwrap_used = "deny"`: library code states its
  invariants with `?` or `expect("why")`, never a bare `unwrap()`.
- `if-addrs` dependency 0.15 → 0.16.
- CI builds `rustuya-core` for `wasm32-unknown-unknown`.

## [0.4.7] — 2026-11-15

### Added

- `Device::watch_failure()` and `LinkFailure`: why a link is down — no address
  or version discovered (`NotLocated`), the TCP dial's OS error (`Dial`, e.g.
  refused or unreachable), `DialTimeout`, `HandshakeTimeout`, an established
  link going `Silent` or `Closed`, or a `Protocol` error. `as_str()` gives a
  stable name (`not_located`, `refused`, `unreachable`, …). Like the other
  watches it publishes changes: the same failure on every retry is written once.

### Fixed

- A v3.1–v3.3 reconnect no longer clears `watch_error`: without a handshake it
  is only a TCP connect and proves nothing about the key, so a device that
  rejected us flapped between "up" and "rejected" on every reconnect. A
  completed v3.4/v3.5 handshake or a decoded response clears it.

## [0.4.6] — 2026-10-18

### Fixed

- Resolve both address and protocol version before dialing: a known IP with
  `Version::Auto` now waits for a concrete discovery version instead of falling
  back to v3.3 and reporting TCP-only success. Versionless announcements remain
  unresolved. Discovery misses use the existing reconnect backoff and acquire no
  connection-limiter permit; later announcements wake the same actor.
- Reject `Version::Auto` without linked discovery as a configuration error.
  Explicit protocol versions continue to work without discovery and take
  precedence over announced versions.

### Added

- `rustuya_core::device::Device::version()` exposes the currently selected
  version so the driver can check readiness without duplicating resolution state.

## [0.4.5] — 2026-10-18

### Added

- Addressless `DeviceBuilder::rediscover(&discovery).connect()` registers an
  actor immediately. Missing addresses request discovery and enter the existing
  reconnect backoff; later announcements supply address/version and wake it.
  Unresolved devices do not acquire connection-limiter permits.
- `ConnectionState` and `Device::watch_connection_state()` distinguish startup
  from a failed first attempt. Repeated failures do not repeat notifications.
- `Discovery::get(id)` reads one cached announcement without scanning the fleet.

### Fixed

- Preserve announced protocol versions received while waiting for a connection
  permit, applying them before dialing instead of dropping them.


## [0.4.4] — 2026-10-18

### Fixed

- Disable closed discovery input channels instead of repeatedly polling them.
- Refresh last-seen timestamps on unchanged announcements so active devices
  remain fresh and cache eviction follows the actual sighting order.
- Zeroize temporary key copies used by commands and heartbeats on drop.
- Remove discovery routes when their device actor exits, without removing a
  newer registration for the same device id.
- Own discovery readers in a `JoinSet`; `Discovery::close()` now waits for the
  actor and its readers to finish, releasing their sockets before returning.
- Round positive sub-millisecond core timer intervals up and saturate oversized
  durations instead of truncating or wrapping. Reject zero heartbeat intervals
  and zero intervals for repeated discovery probes.
- Serialize JSON values without silently substituting an empty wire payload.

## [0.4.3] — 2026-10-06

### Added

- Log one warning when reconnect backoff first reaches its nonzero maximum
  during an outage. Discovery wakes preserve the failure count; a successful
  connection resets it. Individual connection failures remain debug logs.
- `rustuya-core::device::Event::ReconnectBackoffCapped` reports the maximum
  backoff (before jitter) and consecutive failed/lost connection count.
  Consumers exhaustively matching the core event enum must handle this variant.

### Fixed

- Re-registering a device after its previous handle was dropped no longer
  reports a duplicate live discovery route.

## [0.4.2] — 2026-09-30

Re-release of 0.4.1 with no code changes: the v0.4.1 tag was moved during a
manual release, so its GitHub Release and published sources did not line up.
See 0.4.1 below for the changes since 0.4.0.

## [0.4.1] — 2026-09-30

### Changed

- **MSRV is now Rust 1.89** (required by `aes` 0.9.3).
- `rustuya-core` now depends on `rand_core` 0.10: the injected RNG bound is
  `rand_core::Rng` (formerly `RngCore`). `rustuya-tokio` moves to `rand` 0.10.

### Documentation

- GitHub Pages now serves 0.4 guides by default, with the 0.3 documentation
  preserved at `/rustuya/0.3/` and version navigation on every page.
- Restored Pages deployment from master, with rendered-link checks before deploy.

### Repository

- `master` now tracks 0.4. The previous master is preserved unchanged on
  `0.3-stable`, including the 0.3 Rust implementation and Python bindings.
- Removed the default-branch Dependabot entry for the absent `/python` workspace.

## [0.4.0] — 2026-09-30

First stable release of the pure-Rust sans-I/O redesign. Includes all changes
from the 0.4 beta cycle below. Requires Rust 1.88 or later.

### Highlights

- `rustuya-core`: `no_std + alloc` protocol, cryptography, device and discovery
  state machines, with injected time and RNG; bare-metal RISC-V and Cortex-M builds.
- `rustuya-tokio`: managed connections, reconnect/backoff, heartbeat, discovery,
  gateway sub-devices and a shared connection limiter for fleets.
- `rustuya`: facade with an explicit `tokio` feature and `rustuya::tokio::*` API.
- Fire-and-forget commands; receive frames through `listener()` (including visible
  lag), read the last status frame with `watch_status()`, or combine devices with
  `MultiListener`.
- Bounded discovery caches, source-address checks enabled by default, and
  best-effort zeroization of local/session keys.

### Fixed since beta.3

- **An unread TCP peer could freeze the device actor.** A blocked `write_all`
  prevented reads, heartbeat/idle/handshake deadlines and shutdown from running.
  Writes now use nonblocking readiness with a retained partial-frame offset;
  reads and core deadlines continue while the socket applies backpressure.
- `send_timeout` now bounds the total wait for connection **and command-queue
  capacity**. Previously a full queue could wait indefinitely.
- `close()` bypasses the command queue and waits for the actor to exit, including
  during dial, handshake, permit waits or stalled writes. Pending commands and
  partial writes are discarded; dropping the last device handle also stops it.
- Regression tests cover full-queue timeout, shutdown, inbound frames and idle
  liveness under stalled writes, and byte-exact ordered recovery after partial writes.

### Release verification

- Publishing requires the tag's own reusable CI workflow to pass: formatting,
  Clippy, unit/loopback/tuyamock tests, bare-metal builds, rustdoc and Rust 1.88.
- The root Cargo.lock is tracked and CI uses `--locked`; tuyamock is pinned to 0.0.6.
- Tag/version and changelog-section checks run before publishing the three crates.

### Migrating from 0.3

This is a breaking API release. Enable `features = ["tokio"]`, import from
`rustuya::tokio`, and use `Device::builder(...).connect()` or explicit shared
`Discovery`. `status()` becomes `query()`; command calls return `Result<()>`, with
responses arriving asynchronously. Python bindings and the blocking/sync driver
are **not provided in 0.4**; those users should stay on 0.3.x. Embassy/ESP32 is
planned for 0.5+ and is not part of this release.

See [the migration guide](https://github.com/3735943886/rustuya/blob/v0.4.0/docs/MIGRATING-0.4.md) for examples and API mappings.

## [0.4.0-beta.3]

Security hardening of discovery and key handling, plus a few correctness fixes,
from a review of the `0.4-sansio` branch.

### Security

- **Discovery no longer trusts an unauthenticated announcement's claimed address.**
  The UDP discovery keys are public constants, so anyone on the LAN could forge an
  announcement for a known device id; its self-reported `ip` was then handed to
  the linked device as its new dial target. A v3.1/3.3 client would send its
  encrypted control frames to the attacker; v3.4/3.5 cannot complete the
  handshake without the local key, so it degraded to a redial loop. The datagram's
  **source address is now checked against the announced `ip`**
  (`Config::require_source_match` / `DiscoveryBuilder::require_source_match`,
  **on by default**); a mismatch is dropped, counted (`Discovery::rejected`) and
  logged (first at `warn`, then `debug`). Turn it off only behind a relay.
  See DESIGN R5.
- **Discovery memory is bounded.** A flood of forged announcements could grow the
  core cache and the driver's `known` map without limit. New `max_entries` /
  `DiscoveryBuilder::max_devices` (default 16 384) cap both: the core drops a new id
  past the cap; `known` evicts the longest-silent entry. Announced ids must be
  1–64 printable ASCII bytes, `productKey` ≤ 64, and `ip` a unicast IPv4 address
  (unspecified / multicast / broadcast / IPv6 are not devices).
- **Key material is wiped on drop (best effort).** The local key (builder, core
  `Config`), the negotiated session key, and the cipher's key schedules are
  zeroized (`zeroize`, `no_std`-compatible; `aes`/`aes-gcm` `zeroize` features).
- **Release pipeline:** a failed `cargo publish` could not be told apart from
  "already published" (`|| echo` swallowed every error, so a failed publish still
  went green and cut a GitHub Release). Now only "already uploaded/exists" is
  tolerated. Third-party actions in `publish-0.4.yml` are pinned to commit SHAs.

### Fixed

- **IPv6 hosts formed a malformed dial address** (`::1:6668`). `host:port` is now
  bracketed for IPv6 literals in `DeviceBuilder::address` and in rediscovery wakes.
- **Local-IP auto-detection silently degraded on an isolated LAN.** It probed the
  route to a hardcoded public address (`8.8.8.8`), so a network with no default
  route found nothing and fell back to a `0.0.0.0` probe that some firmware
  ignores — with no log. It now routes toward an RFC 5737 documentation address
  (no third party named), falls back to enumerating operational, broadcast-capable,
  non-tunnel interfaces (`if-addrs`), and `warn`s if it still finds none.
- **`known`'s documented bound wasn't real** (DESIGN R4 promised a TTL prune the code
  never had); R4 now describes the actual, capped behaviour.
- A poisoned discovery mutex no longer cascades a panic into every later `find` /
  wake on the shared handle.
- A system clock set before 1970 now `warn`s once instead of silently stamping
  `t = 0` into every request.
- **Flaky E2E tests:** the tuyamock / discovery tests bound fixed ports (567xx) inside
  Linux's ephemeral range (32768–60999), so an unrelated outgoing connection could
  be handed the port first; the mock then died on `Address already in use` (its
  stderr was discarded) and the test only saw `connects: Timeout`. Ports moved below
  the range, and a resilience-test connect failure now reports the mock's exit state
  and stderr.

### Changed

- `DiscoveryBuilder::ports()` is documented as receive-only: active probes always
  target 6666 / 6667 / 7000 (a custom port has no defined wire dialect).
- Crate docs note that `trace` logging prints decoded plaintext payloads.
- `rustuya_core::session::Finished::session_key` is now `Zeroizing<Vec<u8>>`
  (derefs to `Vec<u8>`), and core `device::Config` implements `Drop` — build one
  by field assignment, not struct-update (`..base`) syntax.

## [0.4.0-beta.2]

### Fixed

- **crates.io pages showed no README.** Each of the 3 crates' `Cargo.toml`
  lacked a `readme` field, and no crate directory carried its own copy (only
  the repo root does). `[workspace.package]` now declares `readme =
  "README.md"`, inherited by all 3 via `readme.workspace = true`, so the
  packaged tarball carries it from this version on.

## [0.4.0-beta.1]

The `0.4` sans-io line (branch `0.4-sansio`) — first pre-release.

### Added

- **`Device::sub_discover()`** — ask a gateway to report its sub-devices' online
  status (`subdev_online_stat_query`). Fire-and-forget like every command; the
  sub-device list arrives on `listener()` as a `LanExtStream` frame. Restores 0.3's
  gateway sub-device enumeration, minus the response-correlation machinery.
- **`Device::watch_status()`** — a `watch` of the device's current status frame (last
  non-empty frame), kept as *state* separate from the event stream. A consumer that
  only wants the latest value reads it without ever lagging behind a lossy bus.
- **`MultiListener`** — fan-in over several devices' listeners: `add`/`remove` the
  devices you care about and receive their events on one stream, each tagged with its
  device id (`(String, Event)`). Buffer-free (each device's own bus buffers), so a
  busy device can't evict a quiet one's frames. The sans-io analogue of 0.3's
  `unified_listener`, with dynamic membership and per-device loss visibility.
- **`DeviceBuilder::command_capacity()` / `listener_capacity()`** and
  **`DiscoveryBuilder::capacity()`** — expose the channel depths that were previously
  hardcoded (device 64 / 128, discovery found-bus 256). The listener/found buses are
  `broadcast` rings preallocated per device / per `Discovery`, so their defaults are
  kept modest for fleet scale; all are now documented and tunable.

### Changed

- **The tokio driver's command API is now uniformly fire-and-forget.** Every
  command method returns `Result<()>` and completes once the frame is queued —
  it no longer waits for, or returns, a reply. The Tuya LAN protocol carries no
  request/response token, so a device's status frames and its unsolicited
  pushes are indistinguishable; matching a reply back to a specific call was
  always a FIFO guess that an unrelated push could satisfy by mistake. Replies
  now arrive only on `Device::listener()` — subscribe *before* you fire.
  - `Device::status() -> Result<Value>` → **`query() -> Result<()>`**
  - `request()` / `request_message()` → **`send(cmd, data) -> Result<()>`**
  - `set_dps()` / `set_value()` now return `Result<()>`
  - `DeviceBuilder::request_timeout()` → **`send_timeout()`** — it now bounds
    only the wait for the connection to come up before a fire, not a response
    round-trip.
  - the same renames apply to `SubDevice`.
- **Removed the response-correlation machinery** from the driver (per-request
  `oneshot` waiters and their FIFO delivery). The listener broadcast bus is now
  the single path for every inbound frame.
- **`Listener` now yields `Event`, not `Message`** — `recv()` returns
  `Option<Event>` and the `Stream` item is `Event` (`Frame(Message)` | `Lagged(u64)`).
  A slow-consumer bus gap is delivered as `Event::Lagged(n)` rather than silently
  skipped, so state-tracking consumers can observe loss. This replaces 0.3's tangle of
  five different lag policies (silent-skip, synthetic in-band error event, typed error,
  drop-and-count bridge, swallow-in-Python) with one observable value.

## [0.3.0] — 2026-07-02

Stable release of the 0.3.0 line — the culmination of the `0.3.0-rc.1`
through `0.3.0-rc.10` hardening cycle. The changes below are the ones that
landed after `rc.10`, plus the minimum-version and API items worth calling
out for anyone upgrading from 0.2.x. The per-rc sections that follow retain
the full incremental history.

### Added

- **`Scanner::set_discovery_sources()` / `discovery_sources()`** (on both the
  async `Scanner` and `sync::Scanner`) — pin the explicit source IP(s) the
  *active* discovery broadcast is sent from. Empty (the default) auto-detects
  the source via a kernel route lookup, unchanged from before. On a
  multi-homed host — or when the default route differs from the IoT subnet
  (e.g. a VPN is up) — configure one IPv4 per subnet you want to actively
  probe: each is used as the send socket's bind source (so the broadcast
  egresses the right interface) and as the v3.5 payload `ip` (so devices reply
  to a reachable address). Sending only — the passive listener stays bound to
  `0.0.0.0`, so unsolicited broadcasts are still received on every interface.
  IPv4-only, matching discovery.

### Changed

- **`Scanner::set_bind_address()` now widens a concrete unicast IP to the
  family wildcard.** A socket bound to a specific unicast address does not
  receive limited-broadcast (`255.255.255.255`) discovery packets, so binding
  the listener to a concrete IP silently disabled passive discovery. Such an
  address is now transparently widened to `0.0.0.0` / `::` (with a warning)
  instead of failing quietly; `0.0.0.0`/`::` and loopback are used exactly as
  given. To pin the *source* of active-scan broadcasts, use
  `set_discovery_sources()` instead (see above).

### Minimum versions

- **MSRV is now Rust 1.88** (`rust-version` in both `Cargo.toml` files). The
  binding constraint is let-chains, stabilized in edition-2024 + Rust 1.88.
- **Python bindings: minimum Python is now 3.8** (pyo3 0.28 → 0.29, plus
  `pythonize`); wheels are built `abi3-py38`.

### Highlights from the rc cycle (see the sections below for detail)

- Defense-in-depth hardening across the actor, listener, scanner, and crypto
  paths (rc.1–rc.9).
- `listener()` / `unified_listener()` return `Unpin` streams — no `pin!` at
  call sites (rc.10).
- Dependency tree is free of pre-release crates (aes-gcm 0.11.0 final, rc.9).
- End-to-end coverage against the tuyamock device emulator in CI, no physical
  hardware required (rc.4).

## [0.3.0-rc.10] — 2026-07-01

### API

- **`listener()` and `unified_listener()` now return `Unpin` streams — no
  `pin!` needed at call sites.** `Device::listener()` previously returned a bare
  `async_stream` generator (`!Unpin`), so consuming it with `StreamExt::next()`
  required a `tokio::pin!` / `std::pin::pin!` first, while `unified_listener()`
  was already `Unpin` by way of `select_all` — an inconsistency between the two.
  `listener()` now boxes its stream (`.boxed()`) and both signatures advertise
  `+ Unpin`, so `while let Some(msg) = dev.listener().next().await` compiles
  directly. The `+ Unpin` bound is now part of the public contract, guarding
  against a future refactor silently dropping it. Cost is one heap allocation
  per subscription (not per message); message throughput is unchanged.

### Documentation

- Quick start gains a **Rust (async)** example alongside the sync and Python
  snippets, showing the `#[tokio::main]` + `listener().next().await` pattern.

## [0.3.0-rc.9] — 2026-06-29

### Dependencies

- **`aes-gcm` 0.11.0 final.** The requirement moves from `0.11.0-rc.4` to
  `0.11` now that the crate has cut its stable release; combined with the
  already-stable `aead` 0.6.1 / `aes` 0.9 / `cipher` 0.5, the entire dependency
  tree is now free of pre-release crates. No code change — the GCM (v3.5) and
  ECB (v3.4) crypto paths are unchanged; this is the last pre-release dependency
  cleared before `0.3.0` stable.

## [0.3.0-rc.8] — 2026-06-29

### Fixes

- **Device connect accepts IPv6 literals, link-local zone ids, and
  NAT64-synthesized addresses.** The connect path built its target with
  `format!("{addr}:{port}")`, which mangles an IPv6 literal (`2001:db8::5` →
  the unparseable `2001:db8::5:6668`). It now passes `(host, port)` as a tuple
  so resolution (getaddrinfo) handles bracketless IPv6, link-local zones
  (`fe80::1%eth0`), and NAT64 addresses (`64:ff9b::c0a8:132`). IPv4 literals
  and hostnames are unaffected. Note: device **discovery** remains IPv4-only —
  the Tuya LAN scan is a UDP broadcast (`255.255.255.255`), which has no IPv6
  equivalent and no NAT64 path; on an IPv6-only LAN, connect by explicit
  address (e.g. a NAT64-synthesized one) instead of relying on the scanner.

## [0.3.0-rc.7] — 2026-06-09

### Fleet scale / fixes

- **Listeners replay the device's latched status on subscribe.** A tokio
  broadcast reaches only receivers present at send time, so a device that
  connected before its listener subscribed lost its `ERR_SUCCESS` and stayed
  reported "online"/unknown with no retry — a source of permanent stragglers
  during large onboardings. `DeviceState` now latches the most recent broadcast
  and `listener()` replays it first, so the first observation reflects current
  status regardless of subscribe-vs-broadcast ordering.
- **`install_panic_logging()` writes to raw stderr** (not the `log` facade).
  `log` may be backed by `pyo3-log`, which takes the Python GIL; re-entering
  Python from a panicking non-Python thread (a tokio worker) would abort inside
  the hook and mask the panic. stderr is safe from any thread.

## [0.3.0-rc.6] — 2026-06-09

### Diagnostics

- **`install_panic_logging()`** (Rust + Python) — an opt-in, idempotent
  process-global panic hook that logs every panic's thread, location
  (`file:line:col`), message, and backtrace through the `log` facade (so it
  surfaces via `pyo3-log` / a consumer subscriber), chaining the previous hook.
  For diagnosing intermittent panics in background connection tasks under a
  large-fleet connect storm: the panic location is captured even in stripped
  release builds; the backtrace is best-effort.

## [0.3.0-rc.5] — 2026-06-09

### Fleet scale

- **Opt-in connect-establishment concurrency cap.** New
  `set_connect_concurrency(n)` / `connect_concurrency()` (Rust + Python) bound
  how many devices establish a connection (TCP connect + session-key handshake)
  at once — a connect-storm guard for fleets that come online or reconnect en
  masse. The default is unbounded (unchanged behavior); the permit is held only
  across establishment and released on success/failure/timeout, so a fleet
  larger than the cap cannot deadlock. Applies to initial connect and reconnect.
- **Fleet-scale regression test**: 1000 concurrent device connections, mocks
  split across processes, run as a dedicated CI step. Also asserts the no-cap
  deadlock-freedom property (1000 devices connect under a cap of 50).

## [0.3.0-rc.4] — 2026-06-08

Protocol-parity hardening against the tinytuya reference, plus the
mock-based end-to-end coverage that closes the pre-stable real-device
verification gap.

### Protocol (payload parity with tinytuya)

A new parity harness generates tinytuya's payload for every
version × dev_type × command × data combination and asserts rustuya
produces the identical command code and JSON (210/210 cases match). It
surfaced three wire-level divergences, now fixed:

- **device22 is a dialect layered on the base version**, not a
  replacement. `ProtocolDev22` now delegates every command to the base
  protocol except the status query, so v3.4/v3.5 device22 keeps the
  modern `Control` envelope instead of a legacy shape.
- **v3.2 is always device22** (matching tinytuya's `set_version(3.2)`).
  The status query now goes out as `ControlNew` (0x0d); the previous
  half-applied path sent `DpQuery` (0x0a), which a real v3.2 device
  rejects.
- **`LanExtStream` is version-independent** — the legacy path wrongly
  flattened the body onto the root; it now wraps under `data` for every
  version (`{reqType, data:{…}}`), matching tinytuya.

### Testing

- **tuyamock integration tests** ([`python/tests/test_tuyamock_integration.py`](python/tests/test_tuyamock_integration.py),
  CI `python-integration` job): drive the real client against the
  [tuyamock](https://pypi.org/project/tuyamock/) device emulator across
  v3.1–v3.5 and the device22 dialect — connection, framing, encryption,
  and the v3.4/v3.5 session-key handshake end-to-end, no hardware. This
  replaces the outstanding real-device verification milestone.
- **Listener Arc-bookkeeping tests de-flaked** (~15% → 0%) by building
  test devices without the background connection actor, removing a
  cross-thread `strong_count` race instead of polling around it.

### Python

- `Device(...)` gained a `port` keyword argument (forwards to the Rust
  builder's `.port()`), needed to point the client at a mock on an
  arbitrary port.

## [0.3.0-rc.3] — 2026-05-25

A small follow-up on top of `0.3.0-rc.2`, all in the Scanner subsystem.
Triggered by an active/passive scan behavior audit; nothing was observed
to fail in field testing, but two setter papercuts could surprise a
caller that reconfigured the singleton at runtime.

### Scanner

- **`set_ports` now removes obsolete ports**. Previously it only added
  the diff, so calling `set_ports(&[6667])` after the default
  `[6666, 6667, 7000]` silently kept the original three sockets alive
  instead of narrowing the listen set. The setter now computes a
  symmetric diff: missing ports are added, removed ports have their
  receiver task aborted and socket dropped. The pure helper
  `compute_port_diff` is covered by 5 unit tests.
- **`set_bind_address` now rebinds existing sockets**. Previously the
  new address was stored in `ScannerState` but only took effect on the
  next listener (re)start. Calling it on a running scanner did nothing
  visible. The setter now tears down each receiver task, rebinds its
  socket at the new address, and re-spawns; the dispatcher task and
  `packet_tx` are preserved across the swap so in-flight discovery is
  not interrupted.
- **Listener startup is serialized**. `ensure_passive_listener` now
  acquires a `parking_lot::Mutex<()>` startup guard before reconciling
  ports, so two concurrent first-time callers cannot both observe
  "dispatcher absent" and race to spawn it. Helper-pattern wrapping
  (`reconcile_listener_locked`) keeps the non-reentrant lock from
  deadlocking when setters call into reconciliation while already
  holding the guard.
- **Packet dispatch capacity raised**. `PACKET_CHANNEL_CAPACITY`
  promoted to a named constant and raised `100` → `1024`. The previous
  value left no headroom for fleet-scale bursts; the cost is one
  channel allocation at first listener start.
- **Discovery loop post-MAX simplification**. After the configured
  `MAX_BROADCASTS` are sent, the loop now drops the prior
  "wait one final receive-margin tick then exit" branch. Timing is
  identical (the receive margin was already accounted for in the
  total scan timeout); the change just removes one piece of state and
  one branch from the hot path.

### Documentation

- `docs/technical-notes.md` Scanner section expanded with the
  active/passive scan design intent, an ASCII flow diagram of the
  packet path (socket → receiver tasks → dispatcher → consumers), the
  reasoning behind the cooldown asymmetry between active and passive
  shutdown paths, and notes on the startup guard / packet capacity /
  loop simplification listed above.
- `docs/rust-api.md` `DeviceBuilder` example: `.run()` → `.build()`
  (the deprecated alias was removed in rc.2 and the doc was left
  pointing at it).

## [0.3.0-rc.2] — 2026-05-24

A small follow-up on top of `0.3.0-rc.1` that:

- splits `device.rs` into a `device/` module (no behavior change), so the
  surface is easier to navigate before stable;
- locks in a thick regression-test baseline for the listener subsystem
  (Arc accounting, drop/stop lifecycle, concurrent fan-out, broadcast lag);
- removes all `#[deprecated]` aliases left over from the rc.1 cycle
  (`DeviceBuilder::run` / `sync::DeviceBuilder::run`, the implicit
  `Deref<Target = AsyncDevice>` on `sync::Device`, the top-level FFI
  re-exports `DeviceCommand` / `SubDeviceCommand` / `SyncRequest`);
- collapses `ScannerBuilder` into the `Scanner` singleton — see Scanner
  section below — and stops caching the local-IP lookup, so a host whose
  IP changes mid-process no longer stamps stale addresses into v3.5
  discovery broadcasts;
- fixes three small Device papercuts surfaced while writing the technical
  notes (see Device section below);
- adds [`docs/technical-notes.md`](docs/technical-notes.md), a maintainer-
  facing tour of lifecycles, channels, timers, backoff math, the listener
  model, and the small decisions the layer overview glosses over.

### Scanner

- `ScannerBuilder` (and `sync::ScannerBuilder`) are **removed**. They
  produced an independent `Scanner` instance that bound the same UDP ports
  as the global singleton with `SO_REUSEADDR` — under unicast UDP that
  meant only one of the two sockets received each packet, nondeterministi-
  cally. The builder was unused outside the library itself and silently
  conflicted with the global. Configuration now goes through setters on
  the singleton (`Scanner::get().set_timeout(...)` / `set_ports(...)` /
  `set_bind_address(...)`); the setters take `&self` because `timeout`,
  `bind_addr`, and `ports` are now interior-mutable fields on
  `ScannerState`. The sync mirror gained the same setters.
- The process-wide `LOCAL_IP_CACHE` (a `OnceLock<Option<String>>` around
  `discover_local_ip_blocking`) is **removed**. It froze the host's local
  IP at first call, so any later IP change (DHCP renewal, WiFi switch,
  VPN up/down, container restart) silently stamped the wrong "ip" into
  v3.5 (port 7000) discovery broadcasts for the rest of the process'
  lifetime. The lookup is a kernel route query, sub-millisecond, and only
  runs from `send_discovery_broadcast` at most a few times per active
  scan — so the saved cost was negligible compared to the staleness risk.
  Older protocols (v3.1–v3.4) never carried the local IP in the discovery
  payload and were unaffected either way.

### Device

- **`persist=false` burst collapse**. When a `persist=false` device was
  unreachable and the user fired N requests rapidly, each request got
  its own full exponential backoff sleep, sequentially. Request #10
  could wait hours. New design: on each retry failure we set a
  `cooldown_until = now + backoff` window; requests arriving inside the
  window are rejected immediately as `Offline`; requests arriving after
  the window get an immediate retry with no extra sleep. SYN-storm
  protection preserved, latency for queued requests drops from "minutes
  to hours" to "milliseconds". `ConnectNow` still bypasses the cooldown.
- **Single-device initial-connect jitter**. `Device::new` always slept
  0–5s before its first connect to spread out thundering-herd reconnects
  for fleets of hundreds-to-thousands of devices (the original Python-
  heavy-fleet use case). For a single-device caller this was pure
  latency for no benefit. A new global atomic tracks the last device-
  construction time; if no other device was constructed within 100ms,
  the new device gets zero jitter. Bursty multi-device startup is
  unchanged.
- **`Device::receive()` surfaces broadcast lag**. Previously it
  silently swallowed `RecvError::Lagged(n)` and waited for the next
  message; a state-tracking consumer would never know it had missed
  any. Now returns the new
  `TuyaError::BroadcastLagged { skipped: u64 }` (code `ERR_STATE`) so
  the caller can re-query state or accept the gap.
  `Device::listener()` continues to emit a synthetic `listener_lagged`
  event on its stream — same observability, shape matched to a stream.

### Documentation

- `docs/technical-notes.md` corrected: heartbeats fire ~every 10s of
  idleness (not "5–10s" — the 5s tick alternates skip/fire under the 7s
  minimum gap). Also adds an operational note that the "3 consecutive
  successes" reset rule produces a backoff plateau for ~80%-reliable
  devices, which is intentional but non-obvious.

## [0.3.0-rc.1] — 2026-05-23

A defense-in-depth hardening pass over the 0.2.x line. None of the items
below were observed to fail in production; they protect against edge cases
under stop/restart, runtime reconfiguration, narrow races, and unusual call
patterns. The library's happy-path API surface and on-the-wire behavior are
unchanged.

### Correctness

- **Scanner**: re-creatable `CancellationToken` so `stop_passive_listener()`
  no longer permanently disables the scanner on the next start. (M1.1)
- **Scanner**: single long-lived `mpsc` shared by all receiver tasks; calling
  `set_ports()` after start now actually delivers packets on the newly added
  port. (M1.2)
- **Scanner**: dispatcher `JoinHandle` is tracked alongside receivers so
  `Drop` cleans it up. (M1.3)
- **Device**: discovery notifications now ride a `tokio::sync::watch` channel
  — `Notify::notified()` had a narrow re-subscribe race that could lose a
  publish between two awaits. (M1.4)
- **Device**: `persist=false` retry loop applies exponential backoff between
  user-triggered retries, so rapid commands against an unreachable device no
  longer produce a TCP SYN storm. (M1.5)
- **Device**: `scan_for_prefix` returns `Err(KeyOrVersionError)` instead of
  `Ok(None)` after 1024 garbage bytes; the reader no longer spins silently on
  a desynced stream. (M1.6)
- **Scanner**: `DEFAULT_SCAN_TIMEOUT` is now derived from
  `BROADCAST_INTERVAL`, `MAX_BROADCASTS`, and `RECEIVE_MARGIN` with a
  regression test pinning the invariant. (M1.8)
- **Device**: `close()` / `stop()` use a dedicated `Notify` channel and
  short-circuit any queued user request. The old mpsc `Disconnect` path is
  removed. (M2.1)
- **Device**: `get_cipher` uses read-then-upgrade locking; reader and writer
  halves of the same connection no longer serialize on a write lock. (M2.3)
- **Scanner**: `discover_local_ip` tries multiple non-routing destinations
  (`8.8.8.8`, `255.255.255.255`, TEST-NET-3) and caches the result process-
  wide so the lookup works on air-gapped LANs and never runs more than once.
  (M2.4 / M2.5)
- **Scanner**: `active_scanning` uses `compare_exchange` so two concurrent
  `scan_stream()` callers cannot both spawn discovery loops. (M2.6)
- **Device**: `get_timestamp` logs a warning on clock skew rather than
  silently sending `t=0`. (M2.9)
- **Device**: `seqno` increment uses `wrapping_add` (panic-free in debug; the
  field is informational on the wire — Tuya's LAN protocol does not provide
  request/response correlation, see the inline note in `process_command`).
  (M2.8)

### Synchronous wrapper

- Calling the sync API from inside a tokio runtime now returns a clear
  `TuyaError::io_other` instead of panicking inside `blocking_send`. (M1.7)
- New synchronous shortcuts `Device::fire_close` / `Device::fire_stop` and
  their sync mirrors bypass the worker channel so shutdown can't queue
  behind in-flight commands.
- `sync::Device::listener` now returns `Receiver<Result<TuyaMessage>>` so
  consumers can distinguish a delivered message from a broadcast lag or
  device-offline synthetic. (M3.6)
- `sync::Device` mirrors every async getter/setter (`dev_type`, `version`,
  `timeout`, `port`, `persist`, `nowait`, `is_connected`, `is_stopped`,
  `address`, `config_address`, plus their `set_*` counterparts and
  `connect_now`). The implicit `Deref<Target = AsyncDevice>` is
  **deprecated**; use the explicit `as_async()` accessor instead. (M3.1)

### API hygiene

- `Scanner::timeout`, `bind_addr`, `ports` are now private; mutation must go
  through `set_timeout` / `set_bind_address` / `set_ports`, which run the
  listener reconciliation. (M3.3)
- `DeviceBuilder::run` and `sync::DeviceBuilder::run` are now **deprecated**
  aliases for `build()` — the conventional builder terminal verb. (M3.4)
- `Scanner::discover_device_internal` is now `pub(crate)`. (M3.7)
- The FFI surface used by the Python bindings (`DeviceCommand`,
  `SubDeviceCommand`, `SyncRequest`) is now reachable via
  `rustuya::sync::internal::*` in addition to the top-level paths; the
  top-level paths stay for backward compatibility and will be removed in a
  future minor release. (M3.2)

### Refactoring

- Response-matching logic extracted from `process_command` into the pure
  `match_response` function with full unit-test coverage. (M4.1)
- Per-version protocol `generate_payload` arms factored into shared helpers
  (`apply_update_dps`, `strip_status_heartbeat`, `modern_control_envelope`,
  `modern_lan_ext_stream`, `legacy_lan_ext_stream`) in `protocol/mod.rs`.
  (M4.2)
- Empty `Drop for Device` removed. (M4.3)
- Unused `_prefix` parameter dropped from `decrypt_and_clean_payload`. (M4.4)
- `wait_for_response!` macro replaced with a generic `wait_for_response`
  function. (M4.6)
- Sync worker channel capacities centralized as `CHAN_WORKER_COMMAND_CAPACITY`.
  (M4.7)
- `hex` crate dependency dropped — replaced with a 10-line inline
  `crypto::hex_encode`. (M4.8)

### Documentation

- Rustdoc on `Device::status` and `Device::request` documents the
  request/response correlation gap (Tuya's LAN protocol is structurally
  fire-and-forget; seqno matching is impossible). (M6.3)
- New "Choosing sync vs async" guide in [lib.rs](src/lib.rs) and a panic-
  avoidance note in the [`sync`](src/sync.rs) module. (M6.1 / M6.2)

### Tests

- 24 → 36+ tests covering: lifecycle (`fire_close` / `fire_stop` /
  `close_notify` / drop), runtime-context guard, scanner timing invariant,
  packet_tx lifecycle, dispatch_packet routing, watch-channel migration,
  `match_response` decision table, concurrent active-scanning claim,
  `ConnectionState` invariants.

### Deferred to a follow-up

- **M5.1**: `trait ScannerHandle` / `trait Clock` / generic
  `AsyncRead + AsyncWrite` plumbing — these are most useful as the substrate
  for mock-TCP integration tests; the trait shapes should be designed
  together with those tests rather than guessed up-front.
- **M5.2 (partial)**: in-process mock-TCP server replaying v3.3/v3.4/v3.5
  device traffic for handshake / session-key / dev22 fallback paths.
- **M6.4**: `log` → `tracing` migration. ~50 call sites plus a parallel
  change in the bindings crate; scoped as its own PR.

---

## [0.2.8] — 2025-05-19

Listener resilience and silent-death fixes.

## [0.2.7] — 2025-05-15

Scanner-triggered backoff bypass.

## [0.2.6]

IP-mismatch elevation for fixed-IP devices.

## [0.2.5]

Public-API and idiomatic-Rust cleanup.

<!-- curated by hand; single source of truth for release notes -->
