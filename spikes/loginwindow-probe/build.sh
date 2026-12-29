#!/bin/sh
# Builds and signs macrdp-loginprobe.app next to this script.
set -e
cd "$(dirname "$0")"
APP=macrdp-loginprobe.app
rm -rf "$APP"; mkdir -p "$APP/Contents/MacOS"
cat > "$APP/Contents/Info.plist" <<PL
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>com.clintcan.macrdp.loginprobe</string>
<key>CFBundleExecutable</key><string>macrdp-loginprobe</string>
<key>CFBundleName</key><string>macrdp-loginprobe</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>LSUIElement</key><true/>
</dict></plist>
PL
clang -c -O2 -o legacy.o legacy.c
swiftc -O -import-objc-header legacy.h -o "$APP/Contents/MacOS/macrdp-loginprobe" main.swift legacy.o
codesign --force --options runtime -s "${SIGN_ID:-macrdp-dev}" "$APP"
codesign -dv "$APP" 2>&1 | grep -E 'Identifier|Authority'
