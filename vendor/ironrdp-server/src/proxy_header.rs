//! (vendored, divergence 26) PROXY protocol v2 header reader for connections
//! relayed by a trusted local sidecar (macrdp's tailnet proxy).
//!
//! The sidecar terminates the overlay network and dials the server over
//! loopback, so without this every relayed client looks like `127.0.0.1` with a
//! ~0 ms TCP RTT. It prefixes each connection with a v2 header carrying the real
//! source address and, in a custom TLV, the RTT it measured to that peer.
//!
//! Only the subset the sidecar emits is accepted: `PROXY` command, TCP over
//! IPv4/IPv6. Anything else is an error and the caller drops the connection.
//!
//! Tests live in macrdp's `src/proxy_header_test.rs` (this crate's own tests
//! never run: it is a `[patch.crates-io]` override, not a workspace member).

use core::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use anyhow::{Context as _, Result, bail, ensure};
use tokio::io::{AsyncRead, AsyncReadExt as _};

const SIGNATURE: [u8; 12] = *b"\r\n\r\n\0\r\nQUIT\n";
const FIXED_LEN: usize = 16;
/// Address block + TLVs. The sidecar sends at most 36 + 7 bytes; the cap only
/// bounds the allocation for a malformed length.
const MAX_BODY_LEN: usize = 512;
/// Custom TLV (first of the PP2_TYPE_MIN_CUSTOM..=MAX_CUSTOM range): the
/// sidecar-measured link RTT to the real peer, u32 big-endian milliseconds.
pub const TLV_RTT_MS: u8 = 0xE0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProxyInfo {
    pub src: SocketAddr,
    pub rtt_ms: Option<u32>,
}

/// Read exactly one header from `stream`, leaving the RDP bytes after it unread.
/// No timeout here: the caller bounds it.
pub async fn read<S: AsyncRead + Unpin>(stream: &mut S) -> Result<ProxyInfo> {
    let mut fixed = [0u8; FIXED_LEN];
    stream.read_exact(&mut fixed).await.context("read PROXY v2 fixed header")?;
    let body_len = body_len(&fixed)?;
    let mut body = vec![0u8; body_len];
    stream.read_exact(&mut body).await.context("read PROXY v2 body")?;
    parse_body(fixed[13], &body)
}

/// Validate the 16-byte fixed part and return the body length.
fn body_len(fixed: &[u8; FIXED_LEN]) -> Result<usize> {
    ensure!(fixed[..12] == SIGNATURE, "not a PROXY v2 header");
    ensure!(fixed[12] == 0x21, "unsupported PROXY v2 version/command {:#04x}", fixed[12]);
    let len = usize::from(u16::from_be_bytes([fixed[14], fixed[15]]));
    ensure!(len <= MAX_BODY_LEN, "PROXY v2 body too long ({len})");
    Ok(len)
}

fn parse_body(family: u8, body: &[u8]) -> Result<ProxyInfo> {
    let (src, rest) = match family {
        // AF_INET + STREAM: src, dst, src port, dst port
        0x11 => {
            ensure!(body.len() >= 12, "PROXY v2 IPv4 address block truncated");
            let ip = Ipv4Addr::new(body[0], body[1], body[2], body[3]);
            let port = u16::from_be_bytes([body[8], body[9]]);
            (SocketAddr::new(IpAddr::V4(ip), port), &body[12..])
        }
        // AF_INET6 + STREAM
        0x21 => {
            ensure!(body.len() >= 36, "PROXY v2 IPv6 address block truncated");
            let mut octets = [0u8; 16];
            octets.copy_from_slice(&body[..16]);
            let port = u16::from_be_bytes([body[32], body[33]]);
            (SocketAddr::new(IpAddr::V6(Ipv6Addr::from(octets)), port), &body[36..])
        }
        other => bail!("unsupported PROXY v2 family/protocol {other:#04x}"),
    };

    let mut rtt_ms = None;
    let mut tlvs = rest;
    while !tlvs.is_empty() {
        ensure!(tlvs.len() >= 3, "PROXY v2 TLV header truncated");
        let kind = tlvs[0];
        let len = usize::from(u16::from_be_bytes([tlvs[1], tlvs[2]]));
        let value = tlvs.get(3..3 + len).context("PROXY v2 TLV value truncated")?;
        if kind == TLV_RTT_MS {
            let bytes: [u8; 4] = value.try_into().ok().context("PROXY v2 RTT TLV must be 4 bytes")?;
            rtt_ms = Some(u32::from_be_bytes(bytes));
        }
        tlvs = &tlvs[3 + len..];
    }
    Ok(ProxyInfo { src, rtt_ms })
}
