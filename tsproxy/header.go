package main

import (
	"encoding/binary"
	"net/netip"
)

// PROXY protocol v2, the subset macrdp's --trust-proxy-header accepts
// (vendor/ironrdp-server/src/proxy_header.rs): PROXY command, TCP over IPv4/IPv6,
// plus one custom TLV carrying the link RTT.
var proxyV2Signature = [12]byte{'\r', '\n', '\r', '\n', 0, '\r', '\n', 'Q', 'U', 'I', 'T', '\n'}

// tlvRTTMillis must match TLV_RTT_MS on the Rust side.
const tlvRTTMillis = 0xE0

// proxyV2Header encodes src -> dst. rttMillis < 0 omits the RTT TLV (unknown).
// A mixed IPv4/IPv6 pair is encoded as IPv6 (IPv4-mapped).
func proxyV2Header(src, dst netip.AddrPort, rttMillis int64) []byte {
	srcIP, dstIP := src.Addr().Unmap(), dst.Addr().Unmap()
	v4 := srcIP.Is4() && dstIP.Is4()

	var addrs []byte
	family := byte(0x11) // AF_INET, STREAM
	if v4 {
		s, d := srcIP.As4(), dstIP.As4()
		addrs = append(append(addrs, s[:]...), d[:]...)
	} else {
		family = 0x21 // AF_INET6, STREAM
		s, d := srcIP.As16(), dstIP.As16()
		addrs = append(append(addrs, s[:]...), d[:]...)
	}
	addrs = binary.BigEndian.AppendUint16(addrs, src.Port())
	addrs = binary.BigEndian.AppendUint16(addrs, dst.Port())

	if rttMillis >= 0 {
		if rttMillis > 0xFFFFFFFF {
			rttMillis = 0xFFFFFFFF
		}
		addrs = append(addrs, tlvRTTMillis, 0, 4)
		addrs = binary.BigEndian.AppendUint32(addrs, uint32(rttMillis))
	}

	out := append([]byte{}, proxyV2Signature[:]...)
	out = append(out, 0x21, family) // version 2, PROXY command
	out = binary.BigEndian.AppendUint16(out, uint16(len(addrs)))
	return append(out, addrs...)
}
