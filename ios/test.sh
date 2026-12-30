#!/bin/bash
# UI test: drive the app in a simulator against core/examples/fakemac.rs (never your real
# desktop), restart that server mid-session, then check which input events arrived.
# Run ios/build-core.sh first. Env: SIM="iPhone 18 Pro,OS=27.0"  OUT=<dir for log + screenshots>
set -euo pipefail
cd "$(dirname "$0")"
SIM="${SIM:-iPhone 18 Pro,OS=27.0}"
OUT="${OUT:-$(mktemp -d)}"
mkdir -p "$OUT"; rm -rf "$OUT/result.xcresult" "$OUT/shots"; : > "$OUT/fake.log"
echo "output: $OUT"

cargo build -q --manifest-path core/Cargo.toml --example fakemac
for c in "" 2; do
    [ -f "$OUT/k$c.pem" ] || openssl req -x509 -newkey rsa:2048 -nodes -subj /CN=fakemac -days 30 \
        -keyout "$OUT/k$c.pem" -out "$OUT/c$c.pem" 2>/dev/null
done
serve() { core/target/debug/examples/fakemac 3399 "$OUT/c$1.pem" "$OUT/k$1.pem" >> "$OUT/fake.log" 2>&1 & SERVER=$!; }
serve ""
(cd App && xcodegen -q)
xcodebuild -project App/MacrdpMobile.xcodeproj -scheme MacrdpMobile -destination "platform=iOS Simulator,name=$SIM" \
    -derivedDataPath "$OUT/dd" -resultBundlePath "$OUT/result.xcresult" test </dev/null > "$OUT/xcodebuild.log" 2>&1 & TEST=$!
trap 'kill $SERVER $TEST 2>/dev/null || true' EXIT

# Restart the server when `$1` shows up in the log: Mission Control (⌃↑, up = 72 extended) is the last
# input before a plain restart, Spotlight (space = 57) before one with another key.
restart_on() {
    while kill -0 $TEST 2>/dev/null; do
        if grep -q "$1" "$OUT/fake.log"; then sleep 1; kill $SERVER; sleep 4; serve "$2"; return; fi
        sleep 0.3
    done
}
restart_on "Pressed { code: 72, extended: true }" ""
restart_on "Pressed { code: 57, extended: false }" 2
STATUS=0; wait $TEST || STATUS=$?
grep -E "error:|Test Case.*(passed|failed)" "$OUT/xcodebuild.log" | sort -u || true
xcrun xcresulttool export attachments --path "$OUT/result.xcresult" --output-path "$OUT/shots" >/dev/null || true

want() { if grep -q "$2" "$OUT/fake.log"; then echo "ok   $1"; else echo "FAIL $1"; STATUS=1; fi; }
want "move"             "^Move"
want "click"            "^LeftPressed"
want "right-click"      "^RightPressed"
want "types Latin"      "^UnicodePressed(105)"
want "types Chinese"    "^UnicodePressed(22909)"
want "copy on the Mac"  "^clipboard fetched: copied"
want "paste it back"    "^UnicodePressed(112)"
if grep -q "^clipboard fetched: before" "$OUT/fake.log"; then echo "FAIL took the clipboard at connect"; STATUS=1; else echo "ok   leaves the clipboard alone at connect"; fi
want "AAC sound"        "^sound: AAC"
want "image fetched"    "^image fetched"
want "files fetched"    "^files fetched to the end"
want "photo sent"       "^client file: .* [1-9][0-9]* bytes"
want "new size taken"   "^client took the new size"
want "return"           "^Pressed { code: 28, extended: false }"
want "backspace"        "^Pressed { code: 14, extended: false }"
want "Mission Control"  "^Pressed { code: 72, extended: true }"
# The last one is after the user trusted the new key.
[ "$(grep -c '^client connected' "$OUT/fake.log")" = 3 ] && echo "ok   reconnected" || { echo "FAIL reconnected"; STATUS=1; }
# Each direction is swiped three times, with fingers landing together and one after another.
for k in "up 72" "down 80" "left 77" "right 75"; do set -- $k
    n=$(awk '/^client connected/ {n++} n == 2' "$OUT/fake.log" | grep -c "^Pressed { code: $2, extended: true }" || true)
    [ "$n" = 3 ] && echo "ok   three fingers $1" || { echo "FAIL three fingers $1: $n of 3"; STATUS=1; }
done
# The stand-in runs upstream ironrdp-server, which reports a sideways wheel as a move to where the
# pointer already is (macrdp's vendored copy fixes that): a repeated move is a sideways scroll.
n=$(awk 'BEGIN {last = "Move { x: 0, y: 0 }"} /^client connected/ {c++} c < 2 {next}
     /^Pressed { code: (72|80),/ {v=0} /^Pressed { code: (75|77),/ {v=1}
     /^Move/ {if ($0 == last && v) {n++; v=0} last = $0} END {print n+0}' "$OUT/fake.log")
[ "$n" = 6 ] && echo "ok   sideways scroll" || { echo "FAIL sideways scroll: $n of 6"; STATUS=1; }
# A vertical two-finger slide follows each of the six vertical three-finger ones.
n=$(awk '/^client connected/ {c++} c < 2 {next} /^Pressed { code: (72|80),/ {v=1} /^Pressed { code: (75|77),/ {v=0} /^VerticalScroll/ && v {n++; v=0} END {print n+0}' "$OUT/fake.log")
[ "$n" = 6 ] && echo "ok   two-finger scroll" || { echo "FAIL two-finger scroll: $n of 6"; STATUS=1; }
# The pinch comes before the restart, the slides after it.
if awk '/^client connected/ {n++} n == 1' "$OUT/fake.log" | grep -q "Scroll"; then echo "FAIL pinch also scrolled"; STATUS=1; else echo "ok   pinch does not scroll"; fi
exit $STATUS
