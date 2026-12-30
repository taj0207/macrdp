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
in the iOS Keychain. A Mac can have a second address (home and Tailscale, say): the app tries the first, 0.4 s later the
second as well, and uses the first one that is your Mac.

**Sound** from the Mac plays on the phone, also when the ring switch is on silent; turn it off in the menu.
With `ENABLE_AAC=1` on the Mac it takes about 0.13 Mbit/s in place of 1.4 (other clients that accept AAC then get it too).

**Clipboard**: text copied on the Mac can be pasted on the phone. What the Mac had copied before you connected is left
out, so connecting never replaces what you copied on the phone. The other way, use Type Phone Clipboard in the menu.

**Images and files**: copy them on the Mac, then tap the arrow button that appears (or "Copied on the Mac" in the menu). An
image goes to the phone's clipboard, files to the share sheet. To send some, choose Photos… or Files… in the menu, then
paste on the Mac with ⌘V.

**Picture**: H.265 with this fork's macrdp, H.264 with any other. Measured with the Mac's hardware encoder at 1920×1248,
H.265 looks better at the same bitrate up to about 4 Mbit/s (by 1.5 to 5 dB at 1 Mbit/s). Above 8, scrolling text is
slightly better in H.264. On mobile data also set `ADAPTIVE_BITRATE=1` and `H264_MAX_UNACKED_FRAMES=8` on the Mac.

## Which Mac it talks to

macrdp's certificate is self-signed, so the app remembers each Mac's key at the first successful login. If another
key shows up there later, it stops before sending anything about the account and asks. The first connection to a Mac
is taken on trust: make it on a network you trust. `packaging/install-loginwindow.sh` gives the login window the same
certificate as the desktop, so going from one to the other does not set this off.

## Not done yet

- Built-in tsnet: use the Tailscale app.
- Windows hosts: they connect, but the picture is garbled. Not planned for now. From reading the code (not tested), the
  ironrdp EGFX client drops AVC444 and progressive RemoteFX, and decodes ClearCodec and Planar without drawing them. A fix
  needs at least ClearCodec/Planar drawn, AVC444's base picture shown, and "Prioritize H.264/AVC 444" enabled on the host.
