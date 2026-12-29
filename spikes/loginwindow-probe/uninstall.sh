#!/bin/sh
# Run with sudo.
[ "$(id -u)" = 0 ] || { echo "run with sudo"; exit 1; }
rm -f /Library/LaunchAgents/com.clintcan.macrdp.loginprobe.plist
rm -rf "/Library/Application Support/macrdp-loginprobe"
echo "removed (results stay in /Users/Shared/macrdp-loginprobe-out)."
