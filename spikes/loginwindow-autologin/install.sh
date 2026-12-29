#!/bin/sh
# Run as root: install.sh <user-0600-secrets-dir>  (holds creds + kcpassword; moved, not copied)
set -e
[ "$(id -u)" = 0 ] || { echo "run as root"; exit 1; }
cd "$(dirname "$0")"
D=/var/db/macrdp-autologin; A="/Library/Application Support/macrdp-autologin"
rm -rf $D "$A" /Users/Shared/macrdp-autologin-out
mkdir -p $D "$A"; chmod 700 $D
mv "$1/creds" "$1/kcpassword" $D/; chown root:wheel $D/*; chmod 600 $D/*
cp run.sh "$A/"; chown -R root:wheel "$A"; chmod 755 "$A/run.sh"
rm -rf /Library/Security/SecurityAgentPlugins/MacrdpAutoLogin.bundle
cp -R MacrdpAutoLogin.bundle /Library/Security/SecurityAgentPlugins/
chown -R root:wheel /Library/Security/SecurityAgentPlugins/MacrdpAutoLogin.bundle
cp com.clintcan.macrdp.autologin.plist /Library/LaunchAgents/
chown root:wheel /Library/LaunchAgents/com.clintcan.macrdp.autologin.plist; chmod 644 /Library/LaunchAgents/com.clintcan.macrdp.autologin.plist
echo installed
