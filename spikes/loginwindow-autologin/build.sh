#!/bin/sh
# Builds and signs MacrdpAutoLogin.bundle next to this script.
set -e
cd "$(dirname "$0")"
B=MacrdpAutoLogin.bundle
rm -rf $B; mkdir -p $B/Contents/MacOS
cat > $B/Contents/Info.plist <<PL
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>com.clintcan.macrdp.autologin</string>
<key>CFBundleExecutable</key><string>MacrdpAutoLogin</string>
<key>CFBundlePackageType</key><string>BNDL</string>
</dict></plist>
PL
clang -O2 -Wall -bundle -arch arm64 -framework Security -o $B/Contents/MacOS/MacrdpAutoLogin plugin.c
codesign --force --options runtime -s macrdp-dev $B
