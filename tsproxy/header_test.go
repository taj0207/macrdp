package main

import (
	"bytes"
	"net/netip"
	"testing"
)

// Same bytes the Rust parser tests build (src/proxy_header_test.rs), so both
// ends agree on the wire format.
func TestProxyV2HeaderIPv4WithRTT(t *testing.T) {
	got := proxyV2Header(
		netip.MustParseAddrPort("100.91.122.1:50123"),
		netip.MustParseAddrPort("127.0.0.1:3390"),
		42,
	)
	want := []byte("\r\n\r\n\x00\r\nQUIT\n")
	want = append(want, 0x21, 0x11, 0, 19)
	want = append(want, 100, 91, 122, 1, 127, 0, 0, 1, 0xC3, 0xCB, 0x0D, 0x3E)
	want = append(want, 0xE0, 0, 4, 0, 0, 0, 42)
	if !bytes.Equal(got, want) {
		t.Fatalf("header mismatch\n got % x\nwant % x", got, want)
	}
}

func TestProxyV2HeaderIPv6WithoutRTT(t *testing.T) {
	got := proxyV2Header(
		netip.MustParseAddrPort("[fd7a:115c:a1e0::1]:50000"),
		netip.MustParseAddrPort("127.0.0.1:3390"), // mixed pair -> IPv6
		-1,
	)
	if got[13] != 0x21 || got[14] != 0 || got[15] != 36 || len(got) != 16+36 {
		t.Fatalf("unexpected IPv6 header % x", got)
	}
	if got[16] != 0xfd || got[16+32] != 0xC3 || got[16+33] != 0x50 {
		t.Fatalf("wrong source address/port % x", got[16:])
	}
}
