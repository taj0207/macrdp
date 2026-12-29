// Spike for #237: can a process running INSIDE the loginwindow session
// (a /Library/LaunchAgents agent with LimitLoadToSessionType=LoginWindow)
// capture the login screen and post keyboard/mouse input into it?
//
// It writes a log plus before/after screenshots to OUT_DIR, types "abc"
// (never Return, so no login attempt is spent), then erases it.
// `--no-input` skips all synthetic input, for a safe dry run in a user session.
import AppKit
import IOKit
import IOKit.hidsystem
import IOKit.pwr_mgt
import CoreGraphics
import ScreenCaptureKit

let outDir = "/Users/Shared/macrdp-loginprobe-out"
let noInput = CommandLine.arguments.contains("--no-input")
let rounds = noInput ? 1 : 4

try? FileManager.default.createDirectory(atPath: outDir, withIntermediateDirectories: true,
                                         attributes: [.posixPermissions: 0o755])
let logPath = "\(outDir)/probe.log"
FileManager.default.createFile(atPath: logPath, contents: nil, attributes: [.posixPermissions: 0o644])
let logHandle = FileHandle(forWritingAtPath: logPath)!

func log(_ s: String) {
    let line = "\(ISO8601DateFormatter().string(from: Date())) \(s)\n"
    logHandle.write(line.data(using: .utf8)!)
    FileHandle.standardError.write(line.data(using: .utf8)!)
}

func savePNG(_ img: CGImage, _ name: String) {
    let url = URL(fileURLWithPath: "\(outDir)/\(name).png")
    guard let dst = CGImageDestinationCreateWithURL(url as CFURL, "public.png" as CFString, 1, nil) else {
        log("savePNG \(name): cannot create destination"); return
    }
    CGImageDestinationAddImage(dst, img, nil)
    log("savePNG \(name): \(CGImageDestinationFinalize(dst) ? "ok" : "FAILED") \(img.width)x\(img.height)")
    chmod(url.path, 0o644)
}

func sckCapture(_ name: String) async {
    do {
        let content = try await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: true)
        log("SCK: \(content.displays.count) display(s), \(content.windows.count) window(s)")
        guard let display = content.displays.first else { log("SCK: no display"); return }
        let cfg = SCStreamConfiguration()
        cfg.width = display.width * 2
        cfg.height = display.height * 2
        cfg.showsCursor = true
        let img = try await SCScreenshotManager.captureImage(
            contentFilter: SCContentFilter(display: display, excludingWindows: []), configuration: cfg)
        savePNG(img, name)
    } catch {
        log("SCK \(name) FAILED: \(error)")
    }
}

func cliCapture(_ name: String) {
    let p = Process()
    p.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
    p.arguments = ["-x", "-C", "\(outDir)/\(name).png"]
    do {
        try p.run(); p.waitUntilExit()
        chmod("\(outDir)/\(name).png", 0o644)
        log("screencapture \(name): exit \(p.terminationStatus)")
    } catch { log("screencapture \(name) FAILED: \(error)") }
}

let src = CGEventSource(stateID: .hidSystemState)
func key(_ code: CGKeyCode) {
    for down in [true, false] {
        CGEvent(keyboardEventSource: src, virtualKey: code, keyDown: down)?.post(tap: .cghidEventTap)
        usleep(30_000)
    }
}
func moveMouse(_ p: CGPoint) {
    CGEvent(mouseEventSource: src, mouseType: .mouseMoved, mouseCursorPosition: p,
            mouseButton: .left)?.post(tap: .cghidEventTap)
}
func cursorPos() -> CGPoint { CGEvent(source: nil)?.location ?? .zero }

// --- environment ---
log("start uid=\(getuid()) euid=\(geteuid()) pid=\(getpid()) noInput=\(noInput)")
if let s = CGSessionCopyCurrentDictionary() as? [String: Any] {
    log("CGSession: \(s)")
} else {
    log("CGSession: nil (no WindowServer session)")
}
log("CGPreflightScreenCaptureAccess=\(CGPreflightScreenCaptureAccess()) AXIsProcessTrusted=\(AXIsProcessTrusted())")
let bounds = CGDisplayBounds(CGMainDisplayID())
log("main display \(CGMainDisplayID()) bounds=\(bounds)")

// Give loginwindow time to finish drawing after a logout.
sleep(noInput ? 0 : 8)

// Round 2 of #237: CGEventPost(.cghidEventTap) HANGS at the login window (secure
// input is on: kCGSSessionSecureInputPID). Try each posting path on its own
// thread with a watchdog, and screenshot after each to see what landed.
func attempt(_ name: String, _ body: @escaping () -> Void) -> Bool {
    let done = DispatchSemaphore(value: 0)
    Thread { body(); done.signal() }.start()
    let ok = done.wait(timeout: .now() + 3) == .success
    log("\(name): \(ok ? "returned" : "HUNG (>3s)")")
    return ok
}

func postMouse(_ p: CGPoint, source: CGEventSource?, tap: CGEventTapLocation) {
    CGEvent(mouseEventSource: source, mouseType: .mouseMoved, mouseCursorPosition: p, mouseButton: .left)?.post(tap: tap)
}
func postKey(_ code: CGKeyCode, source: CGEventSource?, tap: CGEventTapLocation) {
    for down in [true, false] {
        CGEvent(keyboardEventSource: source, virtualKey: code, keyDown: down)?.post(tap: tap)
        usleep(30_000)
    }
}

// IOKit's IOHIDPostEvent goes in below the WindowServer's event taps.
func iohidMouse(_ p: CGPoint) -> String {
    let service = IOServiceGetMatchingService(kIOMainPortDefault, IOServiceMatching("IOHIDSystem"))
    guard service != 0 else { return "no IOHIDSystem" }
    var conn: io_connect_t = 0
    let kr = IOServiceOpen(service, mach_task_self_, UInt32(kIOHIDParamConnectType), &conn)
    IOObjectRelease(service)
    guard kr == KERN_SUCCESS else { return "IOServiceOpen kr=\(kr)" }
    typealias PostFn = @convention(c) (io_connect_t, UInt32, IOGPoint, UnsafeRawPointer, UInt32, UInt32, UInt32) -> kern_return_t
    guard let sym = dlsym(UnsafeMutableRawPointer(bitPattern: -2), "IOHIDPostEvent") else { return "no IOHIDPostEvent symbol" }
    let post = unsafeBitCast(sym, to: PostFn.self)
    let data = [UInt8](repeating: 0, count: 128)
    // NX_MOUSEMOVED = 5, kNXEventDataVersion = 2, kIOHIDSetCursorPosition = 2
    let r = data.withUnsafeBytes { post(conn, 5, IOGPoint(x: Int16(p.x), y: Int16(p.y)), $0.baseAddress!, 2, 2, 0) }
    IOServiceClose(conn)
    return "IOHIDPostEvent kr=\(r)"
}

let center = CGPoint(x: bounds.midX, y: bounds.midY)
var n = 0
func step(_ name: String, _ body: @escaping () -> Void) async {
    n += 1
    _ = attempt(name, body)
    usleep(600_000)
    log("cursor now \(cursorPos())")
    await sckCapture("s\(n)-\(name)")
}

// Round 5: why does CRD's CGEventPost(kCGSessionEventTap) type at the login window
// when ours does not? CRD differs in three ways; add them one at a time, cumulatively.
// Each variant types one 'a', screenshots, then erases the same way.
func crdKey(_ code: CGKeyCode) {
    for down in [true, false] {
        let e = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: down)
        e?.flags = CGEventFlags(rawValue: 0)  // CRD always sets flags explicitly
        e?.post(tap: .cgSessionEventTap); usleep(30_000)
    }
}
func wakeUpDisplay() {
    var id: IOPMAssertionID = 0
    IOPMAssertionDeclareUserActivity("macrdp probe" as CFString, kIOPMUserActiveLocal, &id)
}
func shot(_ name: String) async { usleep(600_000); n += 1; await sckCapture("s\(n)-\(name)") }
if !noInput {
    _ = attempt("KA-bgthread-flags0") { crdKey(0x00) }; await shot("KA-bgthread-flags0")
    _ = attempt("KA-erase") { crdKey(0x33) }
    crdKey(0x00); log("KB-mainthread-flags0 posted"); await shot("KB-mainthread-flags0")
    crdKey(0x33)
    let app = NSApplication.shared; app.setActivationPolicy(.accessory); app.finishLaunching()
    wakeUpDisplay(); crdKey(0x00); log("KC-nsapp-wakeup posted"); await shot("KC-nsapp-wakeup")
    crdKey(0x33)
    _ = legacy_key(0x61, 0x00); log("K1-legacy control posted"); await shot("K1-legacy-control")
    _ = legacy_key(0x08, 0x33)
}
log("done")
