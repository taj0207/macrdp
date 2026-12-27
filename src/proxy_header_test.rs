//! Tests for the vendored PROXY protocol v2 reader (divergence 26). They live
//! here because the vendored crate's own `#[cfg(test)]` code never runs.
//! The end-to-end accept-loop behaviour is covered in `conn_test.rs`.

use ironrdp_server::proxy_header::{self, ProxyInfo, TLV_RTT_MS};

/// Build a v2 `PROXY` header for `family` with the given address block + TLVs.
pub(crate) fn header(family: u8, addrs: &[u8], tlvs: &[u8]) -> Vec<u8> {
    let mut v = b"\r\n\r\n\0\r\nQUIT\n".to_vec();
    v.push(0x21);
    v.push(family);
    v.extend_from_slice(&u16::try_from(addrs.len() + tlvs.len()).unwrap().to_be_bytes());
    v.extend_from_slice(addrs);
    v.extend_from_slice(tlvs);
    v
}

/// src 100.91.122.1:50123 -> dst 127.0.0.1:3390
pub(crate) fn v4_addrs() -> Vec<u8> {
    vec![100, 91, 122, 1, 127, 0, 0, 1, 0xC3, 0xCB, 0x0D, 0x3E]
}

pub(crate) fn rtt_tlv(ms: u32) -> Vec<u8> {
    let mut v = vec![TLV_RTT_MS, 0, 4];
    v.extend_from_slice(&ms.to_be_bytes());
    v
}

fn run(bytes: &[u8]) -> anyhow::Result<ProxyInfo> {
    let mut cursor = bytes;
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(proxy_header::read(&mut cursor))
}

#[test]
fn ipv4_with_rtt_skips_unknown_tlvs_and_leaves_rdp_bytes_unread() {
    let tlvs = [&[0x04, 0, 1, 0xAA][..], &rtt_tlv(42)].concat();
    let mut bytes = header(0x11, &v4_addrs(), &tlvs);
    bytes.extend_from_slice(b"\x03\x00");
    let mut cursor = &bytes[..];
    let info = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(proxy_header::read(&mut cursor))
        .unwrap();
    assert_eq!(info.src, "100.91.122.1:50123".parse().unwrap());
    assert_eq!(info.rtt_ms, Some(42));
    assert_eq!(cursor, b"\x03\x00");
}

#[test]
fn ipv6_without_rtt() {
    let mut addrs = vec![0u8; 36];
    addrs[0] = 0xfd;
    addrs[15] = 1;
    addrs[32..34].copy_from_slice(&3390u16.to_be_bytes());
    let info = run(&header(0x21, &addrs, &[])).unwrap();
    assert_eq!(info.src, "[fd00::1]:3390".parse().unwrap());
    assert_eq!(info.rtt_ms, None);
}

#[test]
fn rejects_malformed_headers() {
    // plain RDP (a TPKT) instead of a header
    assert!(run(b"\x03\x00\x00\x13\x0e\xe0\x00\x00\x00\x00\x00\x01\x00\x08\x00\x03").is_err());
    // LOCAL command
    let mut local = header(0x11, &v4_addrs(), &[]);
    local[12] = 0x20;
    assert!(run(&local).is_err());
    // UDP, and unspecified family
    assert!(run(&header(0x12, &v4_addrs(), &[])).is_err());
    assert!(run(&header(0x00, &[], &[])).is_err());
    // address block shorter than the family needs
    assert!(run(&header(0x11, &v4_addrs()[..8], &[])).is_err());
    // TLV value runs past the body
    assert!(run(&header(0x11, &v4_addrs(), &[TLV_RTT_MS, 0, 4, 0, 0])).is_err());
    // RTT TLV of the wrong size
    assert!(run(&header(0x11, &v4_addrs(), &[TLV_RTT_MS, 0, 2, 0, 1])).is_err());
    // stream ends before the declared body
    let full = header(0x11, &v4_addrs(), &[]);
    assert!(run(&full[..full.len() - 1]).is_err());
    // oversized declared length
    let mut huge = header(0x11, &v4_addrs(), &[]);
    huge[14..16].copy_from_slice(&u16::MAX.to_be_bytes());
    assert!(run(&huge).is_err());
}
