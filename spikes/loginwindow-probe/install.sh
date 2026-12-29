#!/bin/sh
# Run with sudo. Copies the probe to a root-owned location (a root agent must
# never execute a user-writable binary) and registers the LoginWindow agent.
set -e
[ "$(id -u)" = 0 ] || { echo "run with sudo"; exit 1; }
cd "$(dirname "$0")"
DEST="/Library/Application Support/macrdp-loginprobe"
rm -rf "$DEST"; mkdir -p "$DEST"
cp -R macrdp-loginprobe.app "$DEST/"
chown -R root:wheel "$DEST"; chmod -R go-w "$DEST"
cp com.clintcan.macrdp.loginprobe.plist /Library/LaunchAgents/
chown root:wheel /Library/LaunchAgents/com.clintcan.macrdp.loginprobe.plist
chmod 644 /Library/LaunchAgents/com.clintcan.macrdp.loginprobe.plist
echo "installed. It runs only at the login window (after you log out)."
