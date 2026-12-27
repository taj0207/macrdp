package main

import (
	"context"
	"encoding/json"
	"log"
	"os"
	"path/filepath"
	"strings"
	"time"

	"tailscale.com/client/local"
)

// nodeStatus is what the menu-bar controller reads from <state-dir>/status.json.
// state is tailscale's backend state: NeedsLogin, NeedsMachineAuth, Starting,
// Running, Stopped, NoState.
type nodeStatus struct {
	State   string   `json:"state"`
	AuthURL string   `json:"auth_url,omitempty"`
	IPs     []string `json:"ips,omitempty"`
	DNSName string   `json:"dns_name,omitempty"`
	Port    int      `json:"port"`
	PID     int      `json:"pid"`
}

// writeStatusLoop polls the node's state and rewrites path whenever it changes.
func writeStatusLoop(ctx context.Context, lc *local.Client, path string, port int) {
	var last []byte
	for {
		if st, err := lc.StatusWithoutPeers(ctx); err == nil {
			s := nodeStatus{State: st.BackendState, AuthURL: st.AuthURL, Port: port, PID: os.Getpid()}
			for _, ip := range st.TailscaleIPs {
				s.IPs = append(s.IPs, ip.String())
			}
			if st.Self != nil {
				s.DNSName = strings.TrimSuffix(st.Self.DNSName, ".")
			}
			if b, _ := json.Marshal(s); string(b) != string(last) {
				if err := writeAtomic(path, b); err != nil {
					log.Printf("status file: %v", err)
				} else {
					last = b
				}
			}
		}
		select {
		case <-ctx.Done():
			return
		case <-time.After(2 * time.Second):
		}
	}
}

func writeAtomic(path string, b []byte) error {
	tmp, err := os.CreateTemp(filepath.Dir(path), ".status-*")
	if err != nil {
		return err
	}
	defer os.Remove(tmp.Name())
	if _, err := tmp.Write(b); err != nil {
		tmp.Close()
		return err
	}
	if err := tmp.Close(); err != nil {
		return err
	}
	return os.Rename(tmp.Name(), path)
}

// exitWithParent exits once the process that started us (macrdp) is gone, so a
// killed macrdp never leaves an orphan node holding the tailnet port.
func exitWithParent(parent int) {
	for range time.Tick(time.Second) {
		if os.Getppid() != parent {
			log.Printf("parent %d exited; stopping", parent)
			os.Exit(0)
		}
	}
}
