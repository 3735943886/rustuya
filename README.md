# rustuya

[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](https://opensource.org/licenses/MIT)

Local-network control and discovery of Tuya devices, in **pure Rust**.

`rustuya` is a **sans-I/O** implementation of the Tuya LAN protocol: a `no_std`
core state machine that owns every protocol decision, driven by a thin I/O layer.
The tokio driver runs it on a desktop/server; the same core is built to run on an
MCU (Embassy/ESP32) behind a different driver — one protocol implementation, many
runtimes.

## Scope

rustuya is built to drive **many devices at once with minimal overhead**, staying
low-level and close to the wire: raw data points (DPS) over the LAN protocol, with
no per-device-type modelling and no cloud. For higher-level, per-device
abstractions (`OutletDevice`, `CoverDevice`, `BulbDevice`, …) or the Tuya Cloud
API, see [tinytuya](https://github.com/jasonacox/tinytuya) — rustuya deliberately
stops at the local protocol layer those build on.

> **Status.** 0.4 is the stable pure-Rust sans-I/O release (Rust 1.89+).
> It is a breaking redesign of 0.3: the Python bindings and blocking/sync API
> remain on 0.3.x. `master` now tracks 0.4; the previous master is preserved on
> [`0.3-stable`](https://github.com/3735943886/rustuya/tree/0.3-stable).
> See [Migrating from 0.3](https://3735943886.github.io/rustuya/MIGRATING-0.4.html) before upgrading.

## Documentation

- [0.4 documentation](https://3735943886.github.io/rustuya/) — getting started, API, discovery and migration.
- [0.3 documentation archive](https://3735943886.github.io/rustuya/0.3/) — the previous Rust async/sync API and Python bindings.

## Layout

| crate | what it is |
|-------|------------|
| [`rustuya`](rustuya) | facade — re-exports a driver crate behind a feature flag (`rustuya::tokio::*` today). The discoverable entry point; the default dependency unless the extra indirection must be avoided. |
| [`rustuya-core`](rustuya-core) | `no_std + alloc` protocol core — framing, crypto (v3.1–v3.5), and the connection + discovery state machines. No sockets, no timers, no clock: the driver injects `now` and an RNG. |
| [`rustuya-tokio`](rustuya-tokio) | the `std` + tokio driver — TCP, UDP discovery, one timer per device, the OS RNG. Depending on it directly instead of the facade removes one crate from the tree. |

## Quick start (tokio)

```toml
[dependencies]
rustuya = { version = "0.4", features = ["tokio"] }
tokio = { version = "1", features = ["full"] }
```

```rust
use rustuya::tokio::{Device, Event, Version};

#[tokio::main]
async fn main() -> rustuya::tokio::Result<()> {
    let device_id = "YOUR_DEVICE_ID"; // Tuya device id (typically 20–22 chars)
    let local_key = "YOUR_LOCAL_KEY"; // 16-char local key (Tuya IoT Platform / tinytuya wizard)

    let dev = Device::builder(device_id, local_key)
        .address("192.168.1.50")
        .version(Version::V3_4)
        .connect()?;

    // The event stream of device pushes (state changes) and query replies.
    // Subscribe *before* firing so the reply can't race the subscription.
    let mut events = dev.listener();

    dev.query().await?;                // fire a status query (fire-and-forget)
    dev.set_value(1, true).await?;     // flip DP 1 (fire-and-forget)

    // Frames arrive here; a slow-consumer gap is Event::Lagged, never a silent drop.
    if let Some(Event::Frame(reply)) = events.recv().await {
        println!("{reply:?}");
    }
    Ok(())
}
```

The connection is managed automatically: a dropped link reconnects with jittered
backoff, a keepalive heartbeat holds it open, and idle-liveness surfaces a
silently-dead peer promptly. Commands are **fire-and-forget** — the Tuya LAN
protocol carries no request/response token, so a device's status frames and
unsolicited pushes are indistinguishable and arrive asynchronously. Pick a reader
by audience: `listener()` for the full event stream (a slow-consumer gap is an
observable `Event::Lagged`, not a silent drop), `watch_status()` for only the
current value with no lag, or a `MultiListener` to fan many devices onto one
id-tagged loop. Connection state itself is separate from the frame stream: `is_connected()` for right now,
`wait_connected()` to await it coming up, `watch_connected()` to react to every
transition, and `watch_error()` for *why* a device won't come up (a wrong local key
or version).

## Fleet

Nothing is process-global — a fleet is many devices sharing a few explicit objects.
One `Discovery` (below) serves them all, and a shared `ConnectLimiter` bounds the
connect storm when a large fleet starts, or reconnects at once after a network blip:

```rust
let limiter = rustuya::tokio::ConnectLimiter::new(128);
let dev = Device::builder(id, key).address(ip).connect_limiter(&limiter).connect()?;
```

The permit covers only the expensive part — the dial plus the v3.4/v3.5 handshake —
and is handed back the moment the device is up, never held for the connection's
lifetime. There is no cap unless one is set.

## Discovery

Devices announce themselves over UDP; some only answer active probes. A shared
`Discovery` handles both, and doubles as the reconnect fast-path.

```rust
use rustuya::tokio::Discovery;

let disco = Discovery::new()?;

// Enumerate the LAN (passive receive + one active probe round).
for info in disco.scan(std::time::Duration::from_secs(5)).await {
    println!("{} at {} ({:?})", info.id, info.ip, info.version);
}

// Or resolve + connect without hand-typing an address (fills in ip and version):
let dev = rustuya::tokio::Device::builder("YOUR_DEVICE_ID", "YOUR_LOCAL_KEY")
    .discover(&disco, std::time::Duration::from_secs(10))
    .await?;
```

To register immediately even while the device is absent, use
`Device::builder(id, key).version(Version::Auto).rediscover(&disco).connect()?`
without an address. `Version::Auto` adopts the announced protocol version; an
explicit version is preserved. A known IP with `Auto` also waits for a concrete
announced version before dialing; an announcement without a version is not
sufficient. `Auto` requires linked discovery. Explicit address and version can
connect without discovery.
Resolution misses and TCP failures use the same reconnect backoff; discovery
announcements wake the existing actor. No placeholder address is used.
`watch_connection_state()` distinguishes initial `Pending`, actual
`Disconnected` (including the first failure), and `Connected`. Repeated failures
notify only once until a successful connection.

Linking a `Discovery` to a device (via `.discover()` or `.rediscover()`) lets a
re-announcement cancel the reconnect backoff and redial immediately — and a
changed IP self-corrects.

Announcements are unauthenticated (the UDP keys are public), so a `Discovery` only
believes one whose claimed `ip` is the address it was actually sent from — anyone on
the LAN could otherwise forge an announcement and redirect a device's reconnect.
That is `DiscoveryBuilder::require_source_match` (on by default; turn it off only
behind a relay), and `max_devices` bounds what a flood of forged ids can pin.

## Design

- **Sans-I/O.** The core decides *which bytes, which port, which timer, whether to
  reconnect*; the driver only moves bytes and arms one timer. This is what lets the
  same protocol code target both tokio and a `no_std` MCU.
- **Injected clock + RNG.** The core reads no clock and generates no randomness —
  the driver passes `now` and an RNG in. That gives `no_std` portability,
  deterministic zero-wall-clock tests, and a guaranteed-fresh IV/nonce per frame.
- **Poll-split FSM** (quinn-proto style): `handle_input` / `handle_timeout` push in;
  `poll_transmit` / `poll_event` / `poll_timeout` pull out, with a single next
  deadline the driver arms one timer for.

## Examples

Runnable against a real device (or the `tuyamock` emulator), in `rustuya-tokio`:

```bash
cargo run --example control -- <id> <key>          # query / set a DP
cargo run --example monitor -- <id> <key>          # watch one device + reconnect
cargo run --example fleet   -- <id:key> <id:key>   # watch many on one MultiListener
cargo run --example scan                            # list devices on the LAN
cargo run --example find    -- <id>                 # resolve one device by probe
cargo run --example sniff                           # raw discovery hex dump
```

`[ip]` and `[version]` are optional trailing args — omit them and they are resolved
from the discovery beacon.

## Testing

```bash
cargo test --workspace                              # unit + loopback + discovery
cargo build -p rustuya-core --no-default-features \
  --target riscv32imc-unknown-none-elf              # the no_std acceptance gate
```

Protocol correctness is gated end-to-end against the independent
[`tuyamock`](https://pypi.org/project/tuyamock/) device emulator (validated against
tinytuya) — connection, framing, crypto, the v3.4/v3.5 handshake, discovery, and
fault-injection resilience. Opt in by pointing `RUSTUYA_TUYAMOCK` at the binary;
tests skip cleanly without it.

## License

MIT — see [LICENSE](LICENSE).
