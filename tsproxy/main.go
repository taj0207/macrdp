// tsproxy joins a tailnet as its own node (tsnet, userspace — no system VPN,
// no admin rights) and relays RDP connections arriving on the tailnet to a
// local macrdp started with --relay-socket. Each relayed connection is
// prefixed with a PROXY protocol v2 header carrying the real peer address and
// the measured tailnet RTT, so macrdp's auth guard, audit log and link-aware
// video logic see the real client instead of 127.0.0.1.
//
// The RDP stream itself (TLS end to end) is copied through unchanged.
package main

import (
	"context"
	"errors"
	"flag"
	"fmt"
	"io"
	"log"
	"math"
	"net"
	"net/netip"
	"os"
	"os/signal"
	"path/filepath"
	"strconv"
	"strings"
	"sync"
	"syscall"
	"time"

	"tailscale.com/client/local"
	"tailscale.com/tailcfg"
	"tailscale.com/tsnet"
)

const (
	// macrdp drops a relayed connection whose header hasn't arrived within a few
	// seconds (HEADER_TIMEOUT), so all slow work (ping, whois) happens BEFORE
	// dialing it.
	pingTimeout  = 1500 * time.Millisecond
	whoisTimeout = time.Second
	dialTimeout  = 3 * time.Second
)

func main() {
	hostname := flag.String("hostname", defaultHostname(), "tailnet node name")
	port := flag.Int("port", 3389, "port to listen on, on the tailnet (3389 = mstsc default, no port to type)")
	target := flag.String("target", defaultTarget(), "macrdp's relay socket (macrdp must run with --relay-socket)")
	stateDir := flag.String("state-dir", defaultStateDir(), "where the node's identity and login state are kept")
	controlURL := flag.String("control-url", "", "coordination server (empty = Tailscale; set for Headscale)")
	verbose := flag.Bool("verbose", false, "log tsnet internals")
	flag.Parse()

	if err := os.MkdirAll(*stateDir, 0o700); err != nil {
		log.Fatalf("state dir: %v", err)
	}
	srv := &tsnet.Server{
		Hostname:   *hostname,
		Dir:        *stateDir,
		ControlURL: *controlURL,
		UserLogf:   log.Printf, // carries the login URL on first run
		Logf:       func(string, ...any) {},
		// AuthKey: read from TS_AUTHKEY by tsnet when set.
	}
	if *verbose {
		srv.Logf = log.Printf
	}
	defer srv.Close()

	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer stop()

	if p, err := strconv.Atoi(os.Getenv("MACRDP_TAILNET_PARENT")); err == nil {
		go exitWithParent(p)
	}

	log.Printf("joining the tailnet as %q (state in %s)", *hostname, *stateDir)
	lc, err := srv.LocalClient() // starts the node without waiting for login
	if err != nil {
		log.Fatalf("local client: %v", err)
	}
	go writeStatusLoop(ctx, lc, filepath.Join(*stateDir, "status.json"), *port)
	status, err := srv.Up(ctx)
	if err != nil {
		log.Fatalf("tailnet up: %v", err)
	}
	log.Printf("on the tailnet: %v", status.TailscaleIPs)

	ln, err := srv.Listen("tcp", fmt.Sprintf(":%d", *port))
	if err != nil {
		log.Fatalf("listen on tailnet :%d: %v", *port, err)
	}
	go func() {
		<-ctx.Done()
		ln.Close()
	}()
	log.Printf("relaying tailnet :%d -> %s", *port, *target)

	for {
		conn, err := ln.Accept()
		if err != nil {
			if ctx.Err() != nil {
				return
			}
			log.Printf("accept: %v", err)
			time.Sleep(100 * time.Millisecond)
			continue
		}
		go relay(ctx, lc, conn, *target)
	}
}

func relay(ctx context.Context, lc *local.Client, conn net.Conn, target string) {
	defer conn.Close()
	src, err1 := netip.ParseAddrPort(conn.RemoteAddr().String())
	dst, err2 := netip.ParseAddrPort(conn.LocalAddr().String())
	if err := errors.Join(err1, err2); err != nil {
		log.Printf("unparseable connection addresses: %v", err)
		return
	}

	rtt, path := measureRTT(ctx, lc, src.Addr())
	who := describePeer(ctx, lc, src)

	up, err := net.DialTimeout("unix", target, dialTimeout)
	if err != nil {
		log.Printf("%s (%s): macrdp at %s unreachable: %v", src, who, target, err)
		return
	}
	defer up.Close()
	if _, err := up.Write(proxyV2Header(src, dst, rtt)); err != nil {
		log.Printf("%s: writing PROXY header: %v", src, err)
		return
	}
	log.Printf("%s (%s) connected, rtt=%s via %s", src, who, rttString(rtt), path)

	start := time.Now()
	var wg sync.WaitGroup
	wg.Add(2)
	go func() { defer wg.Done(); pipe(up, conn) }()
	go func() { defer wg.Done(); pipe(conn, up) }()
	wg.Wait()
	log.Printf("%s disconnected after %s", src, time.Since(start).Round(time.Second))
}

// pipe copies src to dst, then half-closes dst so the other direction can drain.
func pipe(dst, src net.Conn) {
	_, _ = io.Copy(dst, src)
	if cw, ok := dst.(interface{ CloseWrite() error }); ok {
		_ = cw.CloseWrite()
	} else {
		_ = dst.Close()
	}
}

// measureRTT disco-pings the peer over the same path the connection uses
// (direct or DERP relay). -1 = unknown.
func measureRTT(ctx context.Context, lc *local.Client, ip netip.Addr) (int64, string) {
	ctx, cancel := context.WithTimeout(ctx, pingTimeout)
	defer cancel()
	res, err := lc.Ping(ctx, ip, tailcfg.PingDisco)
	if err != nil {
		return -1, "unknown (" + err.Error() + ")"
	}
	if res.Err != "" {
		return -1, "unknown (" + res.Err + ")"
	}
	path := "direct " + res.Endpoint
	if res.DERPRegionCode != "" {
		path = "DERP relay " + res.DERPRegionCode
	}
	return max(1, int64(math.Round(res.LatencySeconds*1000))), path
}

func describePeer(ctx context.Context, lc *local.Client, src netip.AddrPort) string {
	ctx, cancel := context.WithTimeout(ctx, whoisTimeout)
	defer cancel()
	w, err := lc.WhoIs(ctx, src.String())
	if err != nil || w.Node == nil {
		return "unknown node"
	}
	name := strings.TrimSuffix(w.Node.Name, ".")
	if w.UserProfile != nil && w.UserProfile.LoginName != "" {
		return name + ", " + w.UserProfile.LoginName
	}
	return name
}

func rttString(ms int64) string {
	if ms < 0 {
		return "unknown"
	}
	return fmt.Sprintf("%dms", ms)
}

func defaultHostname() string {
	h, err := os.Hostname()
	if err != nil || h == "" {
		return "macrdp"
	}
	h = strings.ToLower(strings.SplitN(h, ".", 2)[0])
	return h + "-rdp"
}

func defaultStateDir() string { return inSupportDir("tsnet") }

func defaultTarget() string { return inSupportDir("relay.sock") }

func inSupportDir(name string) string {
	home, err := os.UserHomeDir()
	if err != nil {
		return name
	}
	return filepath.Join(home, "Library", "Application Support", "macrdp", name)
}
