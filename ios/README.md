# macrdp for iPhone / iPad

A phone-friendly RDP client for connecting to macrdp. The Rust core (`core/`, built on
ironrdp) handles the connection, H.264 decoding (VideoToolbox) and input; the SwiftUI
app (`App/`) handles display, gestures and the keyboard.

## Build

```sh
ios/build-core.sh          # Rust → build/MacrdpCore.xcframework (needs: rustup target add aarch64-apple-ios aarch64-apple-ios-sim)
cd ios/App && xcodegen     # generate MacrdpMobile.xcodeproj (brew install xcodegen)
open MacrdpMobile.xcodeproj
```

Before running on a real iPhone: in Xcode, under Signing, choose your Team and change the Bundle ID (currently `dev.macrdp.mobile`).

Testing the core on the Mac: `MRC_PASSWORD=... cargo run --manifest-path core/Cargo.toml --example probe -- <host> 3389 <user> 5 out.png`

Testing the app: `ios/test.sh` drives it in a simulator against `core/examples/fakemac.rs`, a stand-in Mac that
logs the input it receives. It never touches your real desktop.

## Using it

Held upright, the Mac's screen fills the height and follows the pointer sideways; held sideways, the whole screen fits.
The two floating buttons (drag them out of the way) open the keyboard and a menu with Mission Control, the previous
app, Spotlight, typing the phone's clipboard, zoom and disconnect.

| Gesture (trackpad mode) | Action |
|---|---|
| Slide one finger | Move the pointer (faster slides go further) |
| Tap / two-finger tap | Click / right-click |
| Touch and hold, then slide | Drag |
| Two-finger slide | Scroll, with momentum |
| Pinch | Zoom and move the view |
| Three fingers up / down | Mission Control / the app's windows |
| Three fingers left / right | Switch space |

Direct touch (in the menu): tap where you want to click, slide to drag, touch and hold to right-click.

The keyboard takes any iOS input method (Zhuyin, Pinyin, dictation, emoji): only finished text goes to the Mac.
Above it: sticky ⌘ ⌥ ⌃ ⇧, esc, tab, arrows and common ⌘ shortcuts.

**Screen**: "Same as the Mac" suits mirroring (`VIRTUAL_DISPLAY=0`). "Sized for this device" suits `VIRTUAL_DISPLAY=1`.

If the link breaks (app in the background, network change, the Mac going from its login window to the desktop) the app
reconnects by itself for up to a minute. It does not after a failed login, or when another device takes the session over.

**Macs**: the first screen lists your Macs. Tap one to connect, ⓘ to change it, swipe left to remove it. Passwords are
in the iOS Keychain.

**Sound** from the Mac plays on the phone, also when the ring switch is on silent; turn it off in the menu.

**Clipboard**: text copied on the Mac can be pasted on the phone. What the Mac had copied before you connected is left
out, so connecting never replaces what you copied on the phone. The other way, use Type Phone Clipboard in the menu.

## Which Mac it talks to

macrdp's certificate is self-signed, so the app remembers each address's key at the first successful login. If another
key shows up there later, it stops before sending anything about the account and asks. The first connection to an address
is taken on trust: make it on a network you trust. `packaging/install-loginwindow.sh` gives the login window the same
certificate as the desktop, so going from one to the other does not set this off.

## Not done yet

- A server reactivation (for example on resize) drops the link; the app then reconnects.
- Images and files over the clipboard, built-in tsnet. A Mac reached both at home and over Tailscale needs two entries.
- Sound is uncompressed (1.4 Mbit/s while something plays, nothing during silence). macrdp can send AAC (`ENABLE_AAC=1`);
  the app cannot decode it yet.
- H.265 between this app and macrdp, to use less bandwidth than today's H.264 (AVC420). Next in line if the picture path is
  worked on; both ends need it, and other RDP clients would stay on H.264. The saving is not measured yet.
- Windows hosts: they connect, but the picture is garbled. Not planned for now. From reading the code (not tested), the
  ironrdp EGFX client drops AVC444 and progressive RemoteFX, and decodes ClearCodec and Planar without drawing them. A fix
  needs at least ClearCodec/Planar drawn, AVC444's base picture shown, and "Prioritize H.264/AVC 444" enabled on the host.
