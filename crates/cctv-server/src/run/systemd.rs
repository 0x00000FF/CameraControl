//! sd_notify(3). Silent when not started by systemd.
use std::{
    os::{
        linux::net::SocketAddrExt,
        unix::net::{SocketAddr, UnixDatagram},
    },
    time::Duration,
};

pub fn notify(state: &str) {
    let Some(path) = std::env::var_os("NOTIFY_SOCKET") else {
        return;
    };
    let sent = (|| {
        let bytes = path.as_encoded_bytes();
        let addr = match bytes.strip_prefix(b"@") {
            Some(name) => SocketAddr::from_abstract_name(name)?,
            None => SocketAddr::from_pathname(&path)?,
        };
        UnixDatagram::unbound()?.send_to_addr(state.as_bytes(), &addr)
    })();
    if let Err(e) = sent {
        tracing::warn!("sd_notify: {e}");
    }
}

fn watchdog_interval() -> Option<Duration> {
    let us: u64 = std::env::var("WATCHDOG_USEC").ok()?.parse().ok()?;
    let ours = std::env::var("WATCHDOG_PID").map_or(true, |p| p == std::process::id().to_string());
    (ours && us > 0).then(|| Duration::from_micros(us))
}

/// Reports life while both the async and the blocking threads respond. The
/// database is left out on purpose: restarting would not bring it back, but
/// would interrupt the recording.
pub async fn watchdog() {
    let Some(limit) = watchdog_interval() else {
        return;
    };
    loop {
        if tokio::time::timeout(limit / 4, tokio::task::spawn_blocking(|| ()))
            .await
            .is_ok()
        {
            notify("WATCHDOG=1");
        } else {
            tracing::error!("blocking threads are stuck");
        }
        tokio::time::sleep(limit / 4).await;
    }
}
