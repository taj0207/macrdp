#!/bin/sh
# Build the Rust core for iPhone + simulator and wrap it as MacrdpCore.xcframework
# (static lib + C header + module map, so Swift can `import MacrdpCore`).
set -eu
cd "$(dirname "$0")"
PROFILE=${PROFILE:-release}
export IPHONEOS_DEPLOYMENT_TARGET=17.0 # match the app, or the linker warns per object
FLAG=$([ "$PROFILE" = release ] && echo --release || true)

for t in aarch64-apple-ios aarch64-apple-ios-sim; do
  cargo build --manifest-path core/Cargo.toml --lib --target "$t" $FLAG
done

rm -rf build/headers build/MacrdpCore.xcframework
mkdir -p build/headers
cp core/include/macrdp_mobile.h build/headers/
cat > build/headers/module.modulemap <<'EOF'
module MacrdpCore {
    header "macrdp_mobile.h"
    export *
}
EOF

xcodebuild -create-xcframework \
  -library "core/target/aarch64-apple-ios/$PROFILE/libmacrdp_mobile_core.a" -headers build/headers \
  -library "core/target/aarch64-apple-ios-sim/$PROFILE/libmacrdp_mobile_core.a" -headers build/headers \
  -output build/MacrdpCore.xcframework
