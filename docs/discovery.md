---
title: Discovery in 0.4
---

# Discovery in 0.4

`Discovery` listens for UDP device announcements and sends active probes on
demand. Share one instance across your devices. Discovery is IPv4 broadcast
based; use an explicit address where broadcast discovery cannot reach a device.

## Scan and connect

```rust,no_run
use std::time::Duration;
use rustuya::tokio::{Device, Discovery};

#[tokio::main]
async fn main() -> rustuya::tokio::Result<()> {
    let discovery = Discovery::new()?;
    for info in discovery.scan(Duration::from_secs(5)).await {
        println!("{} at {} ({:?})", info.id, info.ip, info.version);
    }

    let dev = Device::builder("YOUR_DEVICE_ID", "YOUR_LOCAL_KEY")
        .discover(&discovery, Duration::from_secs(10))
        .await?;
    dev.wait_connected(Duration::from_secs(10)).await?;
    println!("Connected to {}", dev.id());
    dev.close().await;
    discovery.close().await;
    Ok(())
}
```

`discover()` resolves the IP and reported protocol version, then links discovery
for reconnect wakes and later IP changes. It fails if the device is not found in time.

## Connect before the device is found

Since 0.4.5, `rediscover(&discovery).connect()` works without an address. It
returns immediately and resolves the device in the background, so a fleet can
register devices that are currently offline:

```rust,no_run
use rustuya::tokio::{Device, Discovery, Version};

#[tokio::main]
async fn main() -> rustuya::tokio::Result<()> {
    let discovery = Discovery::new()?;
    let dev = Device::builder("YOUR_DEVICE_ID", "YOUR_LOCAL_KEY")
        .version(Version::Auto)
        .rediscover(&discovery)
        .connect()?;
    let mut state = dev.watch_connection_state();
    println!("{:?}", *state.borrow_and_update());
    Ok(())
}
```

Misses retry with the normal reconnect backoff, and a later announcement wakes
the device. Unresolved devices do not hold a `ConnectLimiter` permit.

| Address | Version | Behavior with `rediscover` |
| --- | --- | --- |
| unset | `Version::Auto` | Waits for both to be announced |
| unset | explicit | Waits for an address; keeps your version |
| set | `Version::Auto` | Waits for an announced version before dialing (0.4.6+) |
| set | explicit | Dials immediately; discovery supplies wakes and IP changes |

The builder defaults to version 3.3, so set `Version::Auto` to adopt the announced
version. Without linked discovery, `connect()` returns a configuration error if the
address is unset or the version is `Version::Auto`.

## Discovery APIs

| Method | Use |
| --- | --- |
| `scan(window).await` | Trigger an active probe round and list every device heard during the window, already known or not |
| `find(id, timeout).await` | Resolve a device, using cached information if present |
| `get(id)` | Read one device's cached announcement without probing (0.4.5+) |
| `known()` | Snapshot of every device heard so far, including ones now silent |
| `last_seen(id)` | Age of the most recent announcement |
| `discovered()` | Subscribe to discovery events |
| `request_scan()` | Request an on-demand active probe round |

There is no process-global scanner. Re-announcements route directly to linked
devices; a changed IP updates the next dial target. After a failed v3.4/v3.5 handshake
(usually a wrong local key), only a new address or `connect_now()` cuts the reconnect
backoff short; announcements from the same address do not. Cache presence is not proof
that a device is currently reachable—use `last_seen` and connection state.

## Interfaces, bounds and source checks

The builder's `local_ip` / `local_ips` options select the source addresses for
active probing. By default they are detected, one per attached LAN, and looked up
again before each probe round; set them to restrict probing to certain networks.
`ports()` changes receive ports; active probes still target the protocol's standard
ports (6666, 6667 and 7000).

Announcements are not authenticated by a device's local key. By default,
`require_source_match(true)` checks that the announced IP equals the UDP source.
Only disable that check when an intentional relay requires it. `max_devices`
bounds discovery cache entries (default 16,384).
