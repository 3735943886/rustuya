//! A device that rejects our v3.4 handshake (typically a wrong local key) is
//! retried on the backoff curve, not on each of its announcements: repeated failed
//! negotiations are reported to lock up some devices until power-cycled.

// Test helpers outside `#[test]` fns aren't covered by `allow-unwrap-in-tests`.
#![allow(clippy::unwrap_used)]

use std::time::Duration;

use rustuya_tokio::{Device, Discovery, LinkFailure, Version};
use tokio::io::AsyncReadExt;
use tokio::net::{TcpListener, UdpSocket};
use tokio::sync::mpsc;

const ID: &str = "rejected00000000000001";
const DISCO_PORT: u16 = 26692;

/// Accept, read the negotiation, hang up; report each one.
fn rejecting_device(listener: TcpListener) -> mpsc::UnboundedReceiver<()> {
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let mut buf = [0u8; 512];
            if sock.read(&mut buf).await.is_ok_and(|n| n > 0) {
                let _ = tx.send(());
            }
        }
    });
    rx
}

/// Announce from `ip` and return once discovery has processed it, i.e. its wake
/// is already in the device's queue.
async fn announce(disco: &Discovery, ip: &str) {
    let json = format!(r#"{{"gwId":"{ID}","ip":"{ip}","version":"3.4"}}"#);
    let sock = UdpSocket::bind((ip, 0)).await.unwrap();
    let before = std::time::Instant::now();
    sock.send_to(json.as_bytes(), ("127.0.0.1", DISCO_PORT))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while disco.last_seen(ID).is_none_or(|age| age > before.elapsed()) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("announcement processed");
}

#[tokio::test]
async fn only_a_new_address_or_connect_now_cuts_a_rejected_handshakes_backoff_short() {
    let first = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = first.local_addr().unwrap().port();
    let moved = TcpListener::bind(("127.0.0.2", port)).await.unwrap();
    let mut at_first = rejecting_device(first);
    let mut at_moved = rejecting_device(moved);

    let disco = Discovery::builder()
        .ports(vec![DISCO_PORT])
        .active(false)
        .build()
        .unwrap();
    let hour = Duration::from_secs(3600);
    let dev = Device::builder(ID, *b"0123456789abcdef")
        .address("127.0.0.1")
        .port(port)
        .version(Version::V3_4)
        .backoff(hour, hour, Duration::ZERO)
        .rediscover(&disco)
        .connect()
        .unwrap();
    let limit = Duration::from_secs(5);
    let mut failure = dev.watch_failure();
    tokio::time::timeout(limit, failure.wait_for(|f| *f == Some(LinkFailure::Closed)))
        .await
        .expect("handshake rejected")
        .unwrap();
    at_first.recv().await.unwrap();

    // Re-announcing the address that rejected us must not renegotiate there. The
    // move that follows is queued behind those wakes, so once the device is seen
    // at the new address they have all been handled.
    for _ in 0..5 {
        announce(&disco, "127.0.0.1").await;
    }
    announce(&disco, "127.0.0.2").await;
    tokio::time::timeout(limit, at_moved.recv())
        .await
        .expect("a new address is dialed at once");
    assert!(
        at_first.try_recv().is_err(),
        "an unchanged announcement renegotiated"
    );

    // The caller can always force it. (Repeated because it is a no-op until the
    // device has noticed the last hang-up.)
    tokio::time::timeout(limit, async {
        while at_moved.try_recv().is_err() {
            dev.connect_now().await;
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("connect_now redials at once");

    dev.close().await;
    disco.close().await;
}
