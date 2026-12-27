//! Tailnet sidecar supervisor (`--tailnet`).
//!
//! Starts the bundled `macrdp-tailnet` helper (built from `tsproxy/`), which
//! joins a tailnet as its own node and relays RDP clients to us over loopback
//! with a PROXY v2 header (hence `--tailnet` implies `--trust-proxy-header`).
//! The helper is restarted with backoff if it exits, its log lines are folded
//! into ours (the first-run login URL included), and it exits on its own when
//! we do (`MACRDP_TAILNET_PARENT`). Login state and `status.json` (read by the
//! menu-bar controller) live in the helper's state dir.

use std::io::{BufRead, BufReader};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{bail, Result};
use tracing::{info, warn};

const HELPER: &str = "macrdp-tailnet";

/// `MACRDP_TAILNET_HELPER`, else the bundled copy (`../Resources/macrdp-tailnet`
/// from `Contents/MacOS/macrdp`), else the dev build (`tsproxy/tsproxy` up the
/// repo tree from `target/<profile>/macrdp`).
pub fn locate_helper() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("MACRDP_TAILNET_HELPER").map(PathBuf::from) {
        return p.is_file().then_some(p);
    }
    let exe = std::env::current_exe().ok()?;
    let bundled = exe.parent()?.join("../Resources").join(HELPER);
    if bundled.is_file() {
        return Some(bundled);
    }
    let dev = exe.ancestors().nth(3)?.join("tsproxy/tsproxy");
    dev.is_file().then_some(dev)
}

/// The loopback address the helper dials to reach our listener.
pub fn loopback_target(bind: SocketAddr) -> Result<SocketAddr> {
    let ip = match bind.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() || ip.is_loopback() => IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(ip) if ip.is_unspecified() || ip.is_loopback() => IpAddr::V6(Ipv6Addr::LOCALHOST),
        other => bail!(
            "--tailnet needs the listener reachable on loopback, but --bind is {other}; \
             bind 127.0.0.1, 0.0.0.0 or [::] instead"
        ),
    };
    Ok(SocketAddr::new(ip, bind.port()))
}

/// Delay before the next restart: doubles from 2 s up to 60 s, and resets once
/// the helper has stayed up for a minute.
fn next_backoff(prev: Duration, ran: Duration) -> Duration {
    const MIN: Duration = Duration::from_secs(2);
    const MAX: Duration = Duration::from_secs(60);
    if ran >= MAX {
        MIN
    } else {
        (prev * 2).clamp(MIN, MAX)
    }
}

/// Run the helper for the rest of the process lifetime on a background thread.
pub fn spawn_supervisor(helper: PathBuf, target: SocketAddr, control_url: Option<String>) {
    std::thread::Builder::new()
        .name("tailnet-sidecar".into())
        .spawn(move || {
            let mut backoff = Duration::ZERO;
            loop {
                let mut cmd = Command::new(&helper);
                cmd.arg("-target").arg(target.to_string());
                if let Some(url) = &control_url {
                    cmd.arg("-control-url").arg(url);
                }
                cmd.env("MACRDP_TAILNET_PARENT", std::process::id().to_string())
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::piped());
                let started = Instant::now();
                match cmd.spawn() {
                    Ok(mut child) => {
                        info!(pid = child.id(), helper = %helper.display(), %target, "tailnet sidecar started");
                        if let Some(err) = child.stderr.take() {
                            for line in BufReader::new(err).lines().map_while(Result::ok) {
                                // Go's log prefix already carries a timestamp; drop it.
                                let msg = line.get(20..).filter(|_| line.as_bytes().get(4) == Some(&b'/'));
                                info!(target: "macrdp::tailnet", "{}", msg.unwrap_or(&line));
                            }
                        }
                        let status = child.wait();
                        warn!(?status, "tailnet sidecar exited");
                    }
                    Err(e) => warn!("could not start tailnet sidecar {}: {e}", helper.display()),
                }
                backoff = next_backoff(backoff, started.elapsed());
                warn!("restarting tailnet sidecar in {}s", backoff.as_secs());
                std::thread::sleep(backoff);
            }
        })
        .expect("spawning the tailnet supervisor thread");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_target_maps_wildcard_and_loopback_binds() {
        let t = |s: &str| loopback_target(s.parse().unwrap()).map(|a| a.to_string());
        assert_eq!(t("0.0.0.0:3389").unwrap(), "127.0.0.1:3389");
        assert_eq!(t("127.0.0.1:3390").unwrap(), "127.0.0.1:3390");
        assert_eq!(t("[::]:3389").unwrap(), "[::1]:3389");
        assert!(t("192.168.0.60:3389").is_err());
    }

    #[test]
    fn backoff_doubles_caps_and_resets_after_a_long_run() {
        let s = Duration::from_secs;
        assert_eq!(next_backoff(Duration::ZERO, s(0)), s(2));
        assert_eq!(next_backoff(s(2), s(1)), s(4));
        assert_eq!(next_backoff(s(40), s(1)), s(60));
        assert_eq!(next_backoff(s(60), s(120)), s(2));
    }
}
