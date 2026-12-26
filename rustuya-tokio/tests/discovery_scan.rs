//! `scan` / `discover_for` list every device heard during their window: also one
//! discovery already knew, and not one that stays silent.

// Test helpers outside `#[test]` fns aren't covered by `allow-unwrap-in-tests`.
#![allow(clippy::unwrap_used)]

use std::time::Duration;

use rustuya_tokio::{DeviceInfo, Discovery};
use tokio::net::UdpSocket;

const PORT: u16 = 26690;

async fn announce(sock: &UdpSocket, id: &str) {
    let json = format!(r#"{{"gwId":"{id}","ip":"127.0.0.1","version":"3.3"}}"#);
    sock.send_to(json.as_bytes(), ("127.0.0.1", PORT))
        .await
        .unwrap();
}

fn ids(found: &[DeviceInfo]) -> Vec<&str> {
    found.iter().map(|d| d.id.as_str()).collect()
}

#[tokio::test]
async fn every_scan_lists_known_devices_that_are_still_announcing() {
    let disco = Discovery::builder()
        .ports(vec![PORT])
        .active(false)
        .build()
        .unwrap();
    let sock = UdpSocket::bind(("127.0.0.1", 0)).await.unwrap();

    // Both are known before the first scan; only `live` keeps announcing.
    announce(&sock, "gone").await;
    announce(&sock, "live").await;
    tokio::time::timeout(Duration::from_secs(3), async {
        while disco.known().len() < 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("both devices are cached");
    let live = tokio::spawn(async move {
        loop {
            announce(&sock, "live").await;
            tokio::task::yield_now().await;
        }
    });

    let window = Duration::from_millis(300);
    assert_eq!(ids(&disco.scan(window).await), ["live"], "first scan");
    assert_eq!(ids(&disco.scan(window).await), ["live"], "second scan");
    assert_eq!(ids(&disco.discover_for(window).await), ["live"]);
    assert_eq!(disco.known().len(), 2, "the silent one is still known");

    live.abort();
    disco.close().await;
    // A closed discovery hears nothing more, so the window is not waited out.
    tokio::time::timeout(
        Duration::from_secs(3),
        disco.discover_for(Duration::from_secs(3600)),
    )
    .await
    .expect("returns early once closed");
}
