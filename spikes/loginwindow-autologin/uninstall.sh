#!/bin/sh
# Run as root. Puts the login rule, autologin settings and files back.
[ "$(id -u)" = 0 ] || { echo "run as root"; exit 1; }
D=/var/db/macrdp-autologin
if [ -f $D/rule.bak ]; then security authorizationdb write system.login.console < $D/rule.bak; fi
security authorizationdb read system.login.console 2>/dev/null | grep -q MacrdpAutoLogin && echo "WARNING: rule still references MacrdpAutoLogin"
rm -f /etc/kcpassword; defaults delete /Library/Preferences/com.apple.loginwindow autoLoginUser 2>/dev/null
rm -f /Library/LaunchAgents/com.clintcan.macrdp.autologin.plist
rm -rf $D "/Library/Application Support/macrdp-autologin" /Library/Security/SecurityAgentPlugins/MacrdpAutoLogin.bundle
echo "removed (log stays in /Users/Shared/macrdp-autologin-out)"
