// waldo-overlay: Waldo at work, drawn over every display while an agent
// acts, and the hold that keeps the person's mouse and keyboard out of an
// act until he is done.
//
// Waldo starts it and writes one JSON message per line to its stdin. It
// answers on stdout, one line each: "ready lock=on" or "ready lock=off",
// "landed <seq>", "gate on", "gate off", "captured <id> ok" (or "error ..."),
// "veiled", "unveiled", "stopped <how>", and "ended held=<n>" when a session
// on screen ends, with how many of the person's inputs it held.
//
// A session starts when the model first looks (watch: Waldo shows, nothing
// is held) and holds input from the first act (drive). While it shows, the
// helper takes Waldo's screenshots itself, leaving its own windows out, so
// the model never sees the overlay while the person's own recordings do.
// --private leaves the overlay out of every capture instead.
//
// The page it shows (overlay.html) arrives as the constant PAGE, which Waldo
// writes into a second source file when it builds the helper.
//
// Rules that keep the person in charge:
//   1. Input is held only once Waldo acts, while he is on screen, no hard
//      stop waits for an answer, and the screen is unlocked and in the
//      person's session.
//   2. Only the person's own mouse and keyboard are held. Waldo's events
//      carry a tag and pass, and so do events that other apps post.
//   3. The pointer still moves. The person can make the right edge or the
//      top-left corner stop Waldo, in Waldo.app. Both start off.
//   4. Esc pauses Waldo and hands everything back. A real click on the bar's
//      button pauses him, or plays him again. While paused, his tool calls
//      wait for play. A real click on Steer pauses him and opens a line
//      where the person types a note for the AI. Return sends it and plays.
//      A card (questions, the goal, or a small decision) gives the mouse and
//      keyboard back for as long as it is up.
//   5. When stdin closes, the helper quits, and the hold goes with it. A
//      quiet spell with no message from Waldo lets go too.
//
// Two more modes share this binary. --ask shows the box where the person
// types a task for Waldo, with the last answer above it, and prints what
// they typed ("task <text>" or "cancel"). --listen <waldo> waits for
// control-option-W anywhere and runs `<waldo> do`, which asks.
//
// --say <file> shows what the agent says, from that file, as Waldo's words.
//
// --selftest checks the rules for holding input and exits.

import AppKit
import Carbon.HIToolbox
import ImageIO
import ScreenCaptureKit
import WebKit

let agentTag: Int64 = 0x05C7_1A6E
let escKey: Int64 = 53

var home = ""
var idleSeconds = 15.0
var lockWanted = true
var privateOverlay = false
var selftest = false
var askMode = false
var listenFor = ""
var sayPath = ""
var socketPath = ""
var forceBypass: Bool? = nil

var args = Array(CommandLine.arguments.dropFirst())
while !args.isEmpty {
    let flag = args.removeFirst()
    switch flag {
    case "--home": home = args.isEmpty ? home : args.removeFirst()
    case "--idle": idleSeconds = args.isEmpty ? idleSeconds : (Double(args.removeFirst()) ?? idleSeconds)
    case "--no-lock": lockWanted = false
    case "--private": privateOverlay = true
    case "--bypass": forceBypass = true
    case "--no-bypass": forceBypass = false
    case "--ask": askMode = true
    case "--listen": listenFor = args.isEmpty ? listenFor : args.removeFirst()
    case "--say": sayPath = args.isEmpty ? sayPath : args.removeFirst()
    case "--socket": socketPath = args.isEmpty ? socketPath : args.removeFirst()
    case "--selftest": selftest = true
    default: break
    }
}

// MARK: - The rules for holding input

/// What kind of input an event is.
enum Kind {
    case key, keyUp, flags, down, up, dragged, moved, scroll, other
}

func kindOf(_ t: CGEventType) -> Kind {
    switch t {
    case .keyDown: return .key
    case .keyUp: return .keyUp
    case .flagsChanged: return .flags
    case .leftMouseDown, .rightMouseDown, .otherMouseDown: return .down
    case .leftMouseUp, .rightMouseUp, .otherMouseUp: return .up
    case .leftMouseDragged, .rightMouseDragged, .otherMouseDragged: return .dragged
    case .mouseMoved: return .moved
    case .scrollWheel: return .scroll
    default: return .other
    }
}

/// What the tap needs to know about one event.
struct Facts {
    var kind: Kind
    /// Posted by Waldo: it carries his tag.
    var ours = false
    /// Posted by any app, not typed or clicked on a device.
    var posted = false
    var code: Int64 = 0
    var button: Int64 = 0
    /// Global screen points, top-left origin.
    var at = CGPoint.zero
}

enum Verdict: Equatable {
    case pass
    case hold
    /// Esc while held: pause Waldo and hand everything back.
    case pause
    /// A real click on the bar's button: pause, or play if paused or stopped.
    case toggle
    /// A real click on the bar's Stop: the task ends.
    case stop
    /// A real click on the bar's Bypass: flips bypass permissions mode.
    case bypass
    /// The pointer reached the stop corner: stop Waldo, let the move through.
    case corner
    /// The pointer reached the right-hand edge of the screen: stop Waldo, let the move through.
    case rightEdge
    /// A real click on the bar's Steer: pause Waldo and open the steering line.
    case steer
}

/// The hold's state, and the rules. Only the tap thread and the main thread
/// touch it, always under `keeperLock`.
struct Keeper {
    /// Waldo is on screen, so the stop corner, right edge, and the bar's button are live.
    var armed = false
    /// The person's input is held now.
    var holding = false
    /// Bounds of every display, in global points, so the outer right edge can be found.
    var displayRects: [CGRect] = [CGRect(x: 0, y: 0, width: 1920, height: 1080)]
    /// Where the pause and play button is, on each display, in global points.
    var controlRects: [CGRect] = []
    /// Where the stop button is. It shows while Waldo is paused.
    var stopRects: [CGRect] = []
    /// Where the bypass permissions button is, on each display.
    var bypassRects: [CGRect] = []
    /// Where the steer button is, on each display.
    var steerRects: [CGRect] = []
    /// The stop zones, which the person can turn on in Waldo.app's settings.
    var cornerOn = false
    var edgeOn = false
    /// Keys and buttons the person pressed before the hold. Their releases pass.
    var downKeys = Set<Int64>()
    var downButtons = Set<Int64>()
    /// The press that ended a hold keeps its release from reaching an app.
    var swallowKeys = Set<Int64>()
    var swallowButtons = Set<Int64>()
    /// How many of the person's inputs this session held, for the record.
    var held = 0

    static func inCorner(_ p: CGPoint) -> Bool {
        p.x >= 0 && p.x <= 3 && p.y >= 0 && p.y <= 3
    }

    func inRightEdge(_ p: CGPoint) -> Bool {
        for d in displayRects {
            guard p.y >= d.minY && p.y <= d.maxY, p.x >= d.maxX - 4 && p.x <= d.maxX else { continue }
            let beyond = CGPoint(x: d.maxX + 4, y: p.y)
            if !displayRects.contains(where: { $0 != d && $0.contains(beyond) }) {
                return true
            }
        }
        return false
    }

    mutating func decide(_ f: Facts) -> Verdict {
        if f.ours || f.posted { return .pass }
        if armed, f.kind == .moved || f.kind == .dragged || f.kind == .down {
            if cornerOn && Keeper.inCorner(f.at) {
                holding = false
                return .corner
            }
            if edgeOn && inRightEdge(f.at) {
                holding = false
                return .rightEdge
            }
        }
        if f.kind == .keyUp, swallowKeys.remove(f.code) != nil { return .hold }
        if f.kind == .up, swallowButtons.remove(f.button) != nil { return .hold }
        // The bar's buttons take a real click whether input is held or not.
        if armed, f.kind == .down, f.button == 0, stopRects.contains(where: { $0.contains(f.at) }) {
            holding = false
            swallowButtons.insert(f.button)
            return .stop
        }
        if armed, f.kind == .down, f.button == 0, controlRects.contains(where: { $0.contains(f.at) }) {
            holding = false
            swallowButtons.insert(f.button)
            return .toggle
        }
        if armed, f.kind == .down, f.button == 0, bypassRects.contains(where: { $0.contains(f.at) }) {
            swallowButtons.insert(f.button)
            return .bypass
        }
        if armed, f.kind == .down, f.button == 0, steerRects.contains(where: { $0.contains(f.at) }) {
            holding = false
            swallowButtons.insert(f.button)
            return .steer
        }
        if !holding {
            switch f.kind {
            case .key: downKeys.insert(f.code)
            case .keyUp: downKeys.remove(f.code)
            case .down: downButtons.insert(f.button)
            case .up: downButtons.remove(f.button)
            default: break
            }
            return .pass
        }
        switch f.kind {
        case .moved, .flags, .other:
            return .pass
        case .key:
            if f.code == escKey {
                holding = false
                swallowKeys.insert(f.code)
                return .pause
            }
            return .hold
        case .keyUp:
            return downKeys.remove(f.code) != nil ? .pass : .hold
        case .down:
            return .hold
        case .up:
            return downButtons.remove(f.button) != nil ? .pass : .hold
        case .dragged:
            return downButtons.contains(f.button) ? .pass : .hold
        case .scroll:
            return .hold
        }
    }
}

let keeperLock = NSLock()
var keeper = Keeper()

func withKeeper<T>(_ body: (inout Keeper) -> T) -> T {
    keeperLock.lock()
    defer { keeperLock.unlock() }
    return body(&keeper)
}

// MARK: - The stop switch, shared with every Waldo

func stopFile() -> String { home + "/STOP" }
func pauseFile() -> String { home + "/PAUSE" }
func bypassFile() -> String { home + "/BYPASS" }
func agentFile() -> String { home + "/agent" }
func cornerOnFile() -> String { home + "/CORNER_ON" }
func edgeOnFile() -> String { home + "/EDGE_ON" }
func steerFile() -> String { home + "/STEER" }
func steerLogFile() -> String { home + "/steers.jsonl" }

/// The stop zones, as Waldo.app's settings left them. Each is off until it is
/// switched on.
func cornerZoneOn() -> Bool { !home.isEmpty && FileManager.default.fileExists(atPath: cornerOnFile()) }
func edgeZoneOn() -> Bool { !home.isEmpty && FileManager.default.fileExists(atPath: edgeOnFile()) }

/// Appends one line to a file only this user can read.
func appendLine(_ line: String, to path: String) {
    let fm = FileManager.default
    if !fm.fileExists(atPath: path) {
        fm.createFile(atPath: path, contents: nil, attributes: [.posixPermissions: 0o600])
    }
    guard let h = FileHandle(forWritingAtPath: path), let data = (line + "\n").data(using: .utf8) else { return }
    h.seekToEndOfFile()
    h.write(data)
    h.closeFile()
}

/// Queues a steering note the way `waldo steer` does. The AI's next tool
/// result carries it. False for an empty note.
func writeSteer(_ text: String) -> Bool {
    let t = text.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !home.isEmpty, !t.isEmpty else { return false }
    let entry: [String: Any] = ["text": t, "at": Int(Date().timeIntervalSince1970), "by": "overlay"]
    guard let data = try? JSONSerialization.data(withJSONObject: entry),
          let json = String(data: data, encoding: .utf8) else { return false }
    appendLine(json, to: steerFile())
    appendLine(json, to: steerLogFile())
    return true
}
func providersFile() -> String { home + "/providers.json" }

func savePick(agent: String?, model: String?, thinking: String?) {
    guard !home.isEmpty else { return }
    try? FileManager.default.createDirectory(atPath: home, withIntermediateDirectories: true)
    if let agent, !agent.isEmpty {
        try? (agent + "\n").write(toFile: agentFile(), atomically: true, encoding: .utf8)
    }
    let targetAgent = (agent?.isEmpty == false ? agent : nil)
        ?? (try? String(contentsOfFile: agentFile(), encoding: .utf8))?.trimmingCharacters(in: .whitespacesAndNewlines)
        ?? ""
    guard !targetAgent.isEmpty, model != nil || thinking != nil else { return }
    let path = providersFile()
    var root: [String: Any] = [:]
    if let data = FileManager.default.contents(atPath: path),
       let obj = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any] {
        root = obj
    }
    var entry = (root[targetAgent] as? [String: Any]) ?? [:]
    if let model, !model.isEmpty {
        entry["model"] = model
    }
    if let thinking, !thinking.isEmpty {
        entry["thinking"] = thinking
    }
    root[targetAgent] = entry
    if let out = try? JSONSerialization.data(withJSONObject: root, options: [.prettyPrinted, .sortedKeys]),
       let text = String(data: out, encoding: .utf8) {
        try? (text + "\n").write(toFile: path, atomically: true, encoding: .utf8)
    }
}

func stopInForce() -> Bool {
    !home.isEmpty && FileManager.default.fileExists(atPath: stopFile())
}

func pauseInForce() -> Bool {
    !home.isEmpty && FileManager.default.fileExists(atPath: pauseFile())
}

func bypassInForce() -> Bool {
    if let forced = forceBypass { return forced }
    return !home.isEmpty && FileManager.default.fileExists(atPath: bypassFile())
}

func toggleBypass(_ reason: String) {
    let nowOn = !bypassInForce()
    forceBypass = nil
    guard !home.isEmpty else {
        forceBypass = nowOn
        return
    }
    if nowOn {
        let f = ISO8601DateFormatter()
        f.formatOptions = [.withInternetDateTime]
        try? "\(f.string(from: Date())) \(reason)\n".write(toFile: bypassFile(), atomically: true, encoding: .utf8)
    } else {
        try? FileManager.default.removeItem(atPath: bypassFile())
    }
}

/// Pauses the way `waldo pause` does: a time, then the reason. A stop in
/// force stays a stop.
func writePause(_ reason: String) {
    guard !home.isEmpty, !stopInForce() else { return }
    let f = ISO8601DateFormatter()
    f.formatOptions = [.withInternetDateTime]
    try? "\(f.string(from: Date())) \(reason)\n".write(toFile: pauseFile(), atomically: true, encoding: .utf8)
}

/// Play: clears the pause and the stop switch both, as `waldo play` does.
func play() {
    try? FileManager.default.removeItem(atPath: pauseFile())
    try? FileManager.default.removeItem(atPath: stopFile())
}

/// Writes the stop switch the way Waldo does: a time, then the reason. A
/// stop ends the task, so it ends any pause too, once the stop is in place.
func writeStop(_ reason: String) {
    guard !home.isEmpty else { return }
    let f = ISO8601DateFormatter()
    f.formatOptions = [.withInternetDateTime]
    try? "\(f.string(from: Date())) \(reason)\n".write(toFile: stopFile(), atomically: true, encoding: .utf8)
    try? FileManager.default.removeItem(atPath: pauseFile())
}

// MARK: - The event tap

var tapPort: CFMachPort?

func facts(_ type: CGEventType, _ e: CGEvent) -> Facts {
    var f = Facts(kind: kindOf(type))
    f.ours = e.getIntegerValueField(.eventSourceUserData) == agentTag
    f.posted = e.getIntegerValueField(.eventSourceUnixProcessID) != 0
    f.code = e.getIntegerValueField(.keyboardEventKeycode)
    f.button = e.getIntegerValueField(.mouseEventButtonNumber)
    f.at = e.location
    return f
}

let tapCallback: CGEventTapCallBack = { _, type, event, _ in
    if type == .tapDisabledByTimeout || type == .tapDisabledByUserInput {
        if let port = tapPort { CGEvent.tapEnable(tap: port, enable: true) }
        return Unmanaged.passUnretained(event)
    }
    let f = facts(type, event)
    var armedNow = false
    let verdict: Verdict = withKeeper { k in
        armedNow = k.armed
        let v = k.decide(f)
        // The switches are written before the lock is let go, so the main
        // thread can never put the hold back between the two.
        switch v {
        case .pause: writePause("the user pressed esc")
        case .toggle:
            if pauseInForce() || stopInForce() { play() } else { writePause("the user pressed pause") }
        case .corner: writeStop("the pointer is in the top-left corner")
        case .rightEdge: writeStop("the pointer is at the right edge")
        case .stop: writeStop("the user pressed stop")
        case .bypass: toggleBypass("the user pressed bypass")
        case .steer: if !pauseInForce() { writePause("the user is steering") }
        case .hold: k.held += 1
        case .pass: break
        }
        return v
    }
    switch verdict {
    case .pass:
        if armedNow && !f.ours && !f.posted && (f.kind == .moved || f.kind == .dragged) {
            let at = f.at
            DispatchQueue.main.async { overlay.cursorMoved(at) }
        }
        return Unmanaged.passUnretained(event)
    case .hold:
        DispatchQueue.main.async { overlay.blocked() }
        return nil
    case .pause, .toggle, .stop, .bypass:
        DispatchQueue.main.async { overlay.sync(by: "the person") }
        return nil
    case .steer:
        DispatchQueue.main.async { overlay.openSteer() }
        return nil
    case .corner:
        let at = f.at
        DispatchQueue.main.async { overlay.panicHit(at: at, by: "corner") }
        return Unmanaged.passUnretained(event)
    case .rightEdge:
        let at = f.at
        DispatchQueue.main.async { overlay.panicHit(at: at, by: "right-edge") }
        return Unmanaged.passUnretained(event)
    }
}

/// Starts the tap on its own thread, so a busy main thread never slows the
/// person's input. False when macOS refuses one (no Accessibility grant).
func startTap() -> Bool {
    let types: [CGEventType] = [
        .keyDown, .keyUp, .flagsChanged,
        .leftMouseDown, .leftMouseUp, .rightMouseDown, .rightMouseUp, .otherMouseDown, .otherMouseUp,
        .leftMouseDragged, .rightMouseDragged, .otherMouseDragged, .mouseMoved, .scrollWheel,
    ]
    let mask = types.reduce(CGEventMask(0)) { $0 | (CGEventMask(1) << CGEventMask($1.rawValue)) }
    let started = DispatchSemaphore(value: 0)
    var ok = false
    let thread = Thread {
        let port = CGEvent.tapCreate(tap: .cghidEventTap, place: .headInsertEventTap, options: .defaultTap,
                                     eventsOfInterest: mask, callback: tapCallback, userInfo: nil)
            ?? CGEvent.tapCreate(tap: .cgSessionEventTap, place: .headInsertEventTap, options: .defaultTap,
                                 eventsOfInterest: mask, callback: tapCallback, userInfo: nil)
        guard let port else {
            started.signal()
            return
        }
        tapPort = port
        let source = CFMachPortCreateRunLoopSource(kCFAllocatorDefault, port, 0)
        CFRunLoopAddSource(CFRunLoopGetCurrent(), source, .commonModes)
        CGEvent.tapEnable(tap: port, enable: true)
        ok = true
        started.signal()
        CFRunLoopRun()
    }
    thread.qualityOfService = .userInteractive
    thread.start()
    started.wait()
    return ok
}

// MARK: - Waldo's screenshots, without the overlay

/// Writes a JPEG at 70% quality, as Waldo's own screenshots are.
func writeJPEG(_ image: CGImage, to path: String) -> Bool {
    guard let dest = CGImageDestinationCreateWithURL(URL(fileURLWithPath: path) as CFURL, "public.jpeg" as CFString, 1, nil) else { return false }
    CGImageDestinationAddImage(dest, image, [kCGImageDestinationLossyCompressionQuality: 0.7] as CFDictionary)
    return CGImageDestinationFinalize(dest)
}

/// Captures one display, or a rect of it in the display's own points, as a
/// JPEG of exactly `width` by `height` pixels, with every window of this app
/// left out. Calls `done` with nil on success, else what went wrong.
func capture(display id: CGDirectDisplayID, rect: CGRect?, width: Int, height: Int, cursor: Bool, path: String,
             done: @escaping (String?) -> Void) {
    SCShareableContent.getExcludingDesktopWindows(false, onScreenWindowsOnly: false) { content, error in
        guard let content, let display = content.displays.first(where: { $0.displayID == id }) else {
            done(error?.localizedDescription ?? "no display \(id)")
            return
        }
        let me = ProcessInfo.processInfo.processIdentifier
        let mine = content.applications.filter { $0.processID == me }
        let filter = SCContentFilter(display: display, excludingApplications: mine, exceptingWindows: [])
        let config = SCStreamConfiguration()
        config.width = width
        config.height = height
        config.showsCursor = cursor
        config.colorSpaceName = CGColorSpace.sRGB
        if let rect { config.sourceRect = rect }
        SCScreenshotManager.captureImage(contentFilter: filter, configuration: config) { image, error in
            guard let image else {
                done(error?.localizedDescription ?? "no image")
                return
            }
            done(writeJPEG(image, to: path) ? nil : "could not write \(path)")
        }
    }
}

/// Where a screenshot may go: a file in the state folder's `tmp`, by the name
/// Waldo gives his own. Whoever asks for one cannot have it written elsewhere.
func shotPath(_ path: String, home: String) -> String? {
    let name = (path as NSString).lastPathComponent
    let ours = name.range(of: "^shot-[0-9]+-[0-9]+-(raw|out)\\.jpg$", options: .regularExpression) != nil
    let place = ((home as NSString).appendingPathComponent("tmp") as NSString).appendingPathComponent(name)
    return !home.isEmpty && ours && path == place ? place : nil
}

/// True when the other end of a socket is a process of this user, the same
/// check `waldo serve` makes.
func sameUser(_ fd: Int32) -> Bool {
    var uid = uid_t.max, gid = gid_t.max
    return getpeereid(fd, &uid, &gid) == 0 && uid == getuid()
}

// MARK: - The overlay

let socketLock = NSLock()
var socketClients: [Int32] = []

func say(_ line: String) {
    print(line)
    fflush(stdout)
    guard let data = (line + "\n").data(using: .utf8) else { return }
    socketLock.lock()
    var alive: [Int32] = []
    for fd in socketClients {
        let wrote = data.withUnsafeBytes { ptr -> Int in
            guard let base = ptr.baseAddress else { return -1 }
            return Darwin.write(fd, base, ptr.count)
        }
        if wrote >= 0 {
            alive.append(fd)
        } else {
            Darwin.close(fd)
        }
    }
    socketClients = alive
    socketLock.unlock()
}

/// True while the screen is locked or another user has the console.
func sessionAway() -> Bool {
    guard let d = CGSessionCopyCurrentDictionary() as? [String: Any] else { return false }
    if (d["CGSSessionScreenIsLocked"] as? Bool) == true { return true }
    if (d["kCGSSessionOnConsoleKey"] as? Bool) == false { return true }
    return false
}

/// Geometry-only snapshot of one display, deliberately excluding volatile
/// parameters like EDR headroom, brightness, and color space that fire
/// `didChangeScreenParametersNotification` at 60 Hz on HDR displays.
struct ScreenSpec: Equatable {
    let displayID: CGDirectDisplayID
    let frame: CGRect
    let visibleFrame: CGRect
    /// Global screen points, top-left origin.
    let rect: CGRect
    let dockBottom: CGFloat
    let main: Bool
}

enum ScreenChange: Equatable {
    /// Geometry and display set are unchanged (e.g. EDR headroom ramp).
    case none
    /// Same displays in the same order; only frame, visibleFrame, or Dock inset changed.
    case updateGeometry
    /// Displays were added, removed, or primary display changed.
    case rebuild
}

func classifyScreenChange(from old: [ScreenSpec], to new: [ScreenSpec]) -> ScreenChange {
    if old == new { return .none }
    if !old.isEmpty && old.count == new.count
        && zip(old, new).allSatisfy({ $0.displayID == $1.displayID && $0.main == $1.main }) {
        return .updateGeometry
    }
    return .rebuild
}

func snapshotScreens() -> [ScreenSpec] {
    let screens = NSScreen.screens
    let primaryHeight = screens.first?.frame.height ?? 0
    return screens.enumerated().map { (i, screen) in
        let f = screen.frame
        let rect = CGRect(x: f.minX, y: primaryHeight - f.maxY, width: f.width, height: f.height)
        let dockBottom = max(0, screen.visibleFrame.minY - f.minY)
        let id = (screen.deviceDescription[NSDeviceDescriptionKey("NSScreenNumber")] as? NSNumber)?.uint32Value
            ?? CGDirectDisplayID(i + 1)
        return ScreenSpec(displayID: id, frame: f, visibleFrame: screen.visibleFrame, rect: rect, dockBottom: dockBottom, main: i == 0)
    }
}

/// A panel that takes the keyboard without bringing this app to the front,
/// as Spotlight does.
final class AskPanel: NSPanel {
    /// On only while the person has something to type or answer here. At any
    /// other time the keyboard belongs to the app Waldo works in: a panel that
    /// could take it would keep every key and stop that app coming to the front.
    private(set) var takesKeys = false
    override var canBecomeKey: Bool { takesKeys }
    override var canBecomeMain: Bool { false }

    /// The box, the steering line, and the cards are for the person. A click or
    /// a key that Waldo's tools post never reaches them.
    static func takes(tag: Int64) -> Bool { tag != agentTag }

    override func sendEvent(_ event: NSEvent) {
        guard AskPanel.takes(tag: event.cgEvent?.getIntegerValueField(.eventSourceUserData) ?? 0) else { return }
        super.sendEvent(event)
    }

    /// The box, the steering line, or a card opens, with the keyboard.
    func takeKeys(_ page: NSView) {
        allowKeys()
        orderFrontRegardless()
        makeKeyAndOrderFront(nil)
        makeFirstResponder(page)
    }

    func allowKeys() { takesKeys = true }

    /// Hands the keyboard back. macOS gives it to the app in front only once
    /// this panel leaves the screen, so it goes and comes straight back.
    func letGoOfKeys() {
        takesKeys = false
        guard isKeyWindow else { return }
        orderOut(nil)
        orderFrontRegardless()
    }
}

final class Overlay: NSObject, WKScriptMessageHandler {
    struct Display {
        let displayID: CGDirectDisplayID
        let window: AskPanel
        let web: WKWebView
        /// Global screen points, top-left origin.
        var rect: CGRect
        var visible: NSRect
        var dockBottom: CGFloat
        var main: Bool
        var ready = false
        var control: CGRect?
        var stop: CGRect?
        var bypass: CGRect?
        var steer: CGRect?
        var deck: CGRect?
    }

    var displays: [Display] = []
    var screenSpecs: [ScreenSpec] = []
    var screenChangeTimer: Timer?
    var lockAvailable = false
    /// Waldo is on screen.
    var on = false
    /// He is currently performing a screen action, so input may be held.
    var driving = false
    /// The input bar is waiting for the person to type a task.
    var asking = false
    /// A task is running in `waldo do`, so the bar stays up between tool calls.
    var taskRunning = false
    /// Another app's AI drives this run, over MCP. There is no word for its
    /// end, so the hold lets go after a quiet spell and the bar stays.
    var driverRun = false
    /// The steering line is open: the person types a note for the AI.
    var steering = false
    /// Steer paused Waldo, so closing the line without a note plays him again.
    var steerPaused = false
    /// A card waits for the person: questions, the goal, or a small decision.
    var carding = false
    var askRequest: [String: Any]?
    var pendingRun: [String: Any]?
    var pendingSteps: [[String: Any]] = []
    var shownPlan = ""
    var lastPickSig = ""
    var follow: Timer?
    var focusSignal: DispatchSourceSignal?
    var gateOpen = false
    /// The switches as last seen: the person can throw them here, in the menu bar, or in a terminal.
    var paused = false
    var stopped = false
    var bypassed = false
    var stoppedAt = Date.distantPast
    var away = false
    var announced = false
    var lastMessage = Date()
    var lastNudge = Date.distantPast
    var lastCursorAt = Date.distantPast
    var wasNearRight = false
    var timer: Timer?
    /// When the say file last changed.
    var saidAt: Date?

    /// Keeps the display on. Without it, a Mac on battery can lock itself while
    /// the model thinks, and then nothing Waldo does can land.
    var awake: NSObjectProtocol?

    /// The display stays on while Waldo works, not while he is paused, stopped, or done.
    static func staysAwake(on: Bool, paused: Bool, stopped: Bool) -> Bool { on && !paused && !stopped }

    func updateAwake(_ want: Bool) {
        if want && awake == nil {
            awake = ProcessInfo.processInfo.beginActivity(options: .idleDisplaySleepDisabled, reason: "Waldo is working")
        } else if !want, let held = awake {
            ProcessInfo.processInfo.endActivity(held)
            awake = nil
        }
    }

    var pagesReady: Bool { !displays.isEmpty && displays.allSatisfy { $0.ready } }

    func start() {
        build()
        away = sessionAway()
        focusOnSignal()
        NSEvent.addGlobalMonitorForEvents(matching: [.mouseMoved, .leftMouseDragged, .rightMouseDragged]) { [weak self] _ in
            self?.updateAskMouse()
        }
        NSEvent.addLocalMonitorForEvents(matching: [.mouseMoved, .leftMouseDragged, .rightMouseDragged]) { [weak self] ev in
            self?.updateAskMouse()
            return ev
        }
        NotificationCenter.default.addObserver(forName: NSApplication.didChangeScreenParametersNotification, object: nil, queue: .main) { [weak self] _ in
            self?.handleScreenParametersChanged()
        }
        let lockNames = ["com.apple.screenIsLocked", "com.apple.screensaver.didstart"]
        let unlockNames = ["com.apple.screenIsUnlocked", "com.apple.screensaver.didstop"]
        for name in lockNames {
            DistributedNotificationCenter.default().addObserver(forName: .init(name), object: nil, queue: .main) { [weak self] _ in
                self?.away = true
                self?.updateHold()
            }
        }
        for name in unlockNames {
            DistributedNotificationCenter.default().addObserver(forName: .init(name), object: nil, queue: .main) { [weak self] _ in
                self?.away = sessionAway()
                self?.updateHold()
            }
        }
        let ws = NSWorkspace.shared.notificationCenter
        for name in [NSWorkspace.sessionDidResignActiveNotification, NSWorkspace.screensDidSleepNotification] {
            ws.addObserver(forName: name, object: nil, queue: .main) { [weak self] _ in
                self?.away = true
                self?.updateHold()
            }
        }
        for name in [NSWorkspace.sessionDidBecomeActiveNotification, NSWorkspace.screensDidWakeNotification] {
            ws.addObserver(forName: name, object: nil, queue: .main) { [weak self] _ in
                self?.away = sessionAway()
                self?.updateHold()
            }
        }
        Timer.scheduledTimer(withTimeInterval: 0.25, repeats: true) { [weak self] _ in self?.tick() }
    }

    /// One window and one page per display, above everything, letting clicks through.
    func build(with specs: [ScreenSpec]? = nil) {
        let used = specs ?? snapshotScreens()
        screenSpecs = used
        for spec in used {
            let f = spec.frame
            let window = AskPanel(contentRect: f, styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
            window.isOpaque = false
            window.backgroundColor = .clear
            window.hasShadow = false
            window.ignoresMouseEvents = true
            window.level = NSWindow.Level(rawValue: Int(CGWindowLevelForKey(.overlayWindow)))
            window.isFloatingPanel = true
            window.hidesOnDeactivate = false
            window.becomesKeyOnlyIfNeeded = false
            window.collectionBehavior = [.canJoinAllSpaces, .stationary, .fullScreenAuxiliary, .ignoresCycle]
            // Waldo's own screenshots leave it out either way. Private also hides
            // it from the person's own screenshots and recordings.
            window.sharingType = privateOverlay ? .none : .readOnly
            window.isReleasedWhenClosed = false
            window.title = "Waldo overlay"
            let config = WKWebViewConfiguration()
            config.userContentController.add(self, name: "waldo")
            let web = WKWebView(frame: NSRect(origin: .zero, size: f.size), configuration: config)
            web.setValue(false, forKey: "drawsBackground")
            web.autoresizingMask = [.width, .height]
            web.setAccessibilityElement(false)
            web.loadHTMLString(PAGE, baseURL: nil)
            window.contentView = web
            window.setFrame(f, display: false)
            displays.append(Display(displayID: spec.displayID, window: window, web: web, rect: spec.rect, visible: spec.visibleFrame, dockBottom: spec.dockBottom, main: spec.main))
        }
        let rects = displays.map { $0.rect }
        if !rects.isEmpty {
            withKeeper { $0.displayRects = rects }
        }
    }

    /// Reconciles `NSApplication.didChangeScreenParametersNotification` without
    /// tearing down WKWebViews on 60 Hz EDR headroom ramps or Dock auto-hide.
    func handleScreenParametersChanged() {
        let next = snapshotScreens()
        guard !next.isEmpty else { return }
        let change = classifyScreenChange(from: screenSpecs, to: next)
        if change == .none { return }
        screenChangeTimer?.invalidate()
        let delay: TimeInterval = (change == .updateGeometry) ? 0.06 : 0.20
        screenChangeTimer = Timer.scheduledTimer(withTimeInterval: delay, repeats: false) { [weak self] _ in
            guard let self else { return }
            self.screenChangeTimer = nil
            let settled = snapshotScreens()
            guard !settled.isEmpty else { return }
            switch classifyScreenChange(from: self.screenSpecs, to: settled) {
            case .none:
                return
            case .updateGeometry:
                self.applyGeometryUpdate(settled)
            case .rebuild:
                self.rebuild(with: settled)
            }
        }
    }

    /// Updates frames and Dock insets in place while preserving existing
    /// WKWebViews and any text typed into Waldo's box.
    func applyGeometryUpdate(_ specs: [ScreenSpec]) {
        guard specs.count == displays.count else {
            rebuild(with: specs)
            return
        }
        screenSpecs = specs
        for (i, spec) in specs.enumerated() {
            displays[i].rect = spec.rect
            displays[i].visible = spec.visibleFrame
            displays[i].dockBottom = spec.dockBottom
            displays[i].main = spec.main
            displays[i].window.setFrame(spec.frame, display: true)
            displays[i].web.frame = NSRect(origin: .zero, size: spec.frame.size)
            if displays[i].ready {
                forward([
                    "t": "screen",
                    "x": spec.rect.minX,
                    "y": spec.rect.minY,
                    "w": spec.rect.width,
                    "h": spec.rect.height,
                    "main": spec.main,
                    "dockBottom": Double(spec.dockBottom),
                    "maxHeight": Int(spec.visibleFrame.height * 0.62),
                    "initial": false,
                ], to: i)
            }
        }
        updateHold()
        updateAskMouse()
    }

    func rebuild(with specs: [ScreenSpec]? = nil) {
        let next = specs ?? snapshotScreens()
        guard !next.isEmpty else { return }
        for d in displays {
            d.web.stopLoading()
            d.web.configuration.userContentController.removeScriptMessageHandler(forName: "waldo")
            d.window.orderOut(nil)
            d.window.contentView = nil
            d.window.close()
        }
        displays = []
        screenSpecs = []
        updateHold()
        build(with: next)
        if on || asking { for d in displays { d.window.orderFrontRegardless() } }
        // A new panel has to take the keys the old one took.
        if asking || steering || carding { displays[0].window.allowKeys() }
    }

    func forward(_ msg: [String: Any], to only: Int? = nil) {
        guard let data = try? JSONSerialization.data(withJSONObject: msg),
              let json = String(data: data, encoding: .utf8) else { return }
        for (i, d) in displays.enumerated() where d.ready && (only == nil || only == i) {
            d.web.evaluateJavaScript("waldo.handle(\(json))", completionHandler: nil)
        }
    }

    func showMessage(_ text: String?) -> [String: Any] {
        var m: [String: Any] = [
            "t": "show",
            "locked": lockAvailable && lockWanted && driving,
            "controls": lockAvailable,
            "mode": driving ? "drive" : "watch",
            "bypass": bypassInForce(),
            "corner": cornerZoneOn(),
            "edge": edgeZoneOn(),
        ]
        if let text, !text.isEmpty { m["text"] = text }
        return m
    }

    /// Sets the hold from everything that bears on it. The stop switch is
    /// read under the same lock the tap uses.
    func updateHold() {
        let want = on && driving && !asking && !steering && !carding && !gateOpen && !away && lockAvailable && lockWanted && pagesReady
        updateAwake(Overlay.staysAwake(on: on, paused: pauseInForce(), stopped: stopInForce()))
        let rects = displays.map { $0.rect }
        let corner = cornerZoneOn(), edge = edgeZoneOn()
        withKeeper { k in
            let halted = stopInForce() || pauseInForce()
            k.armed = on && !asking
            k.holding = want && !halted
            k.cornerOn = corner
            k.edgeOn = edge
            if !rects.isEmpty { k.displayRects = rects }
            if !k.armed {
                k.controlRects = []
                k.stopRects = []
                k.bypassRects = []
                k.steerRects = []
            }
        }
    }

    /// Streams cursor proximity when the person moves toward the right-hand
    /// panic edge, and stays quiet while the pointer is elsewhere.
    func cursorMoved(_ pt: CGPoint) {
        guard on, !asking, !stopped, !paused, !gateOpen, withKeeper({ $0.edgeOn }) else {
            if wasNearRight {
                wasNearRight = false
                forward(["t": "cursor", "near": false])
            }
            return
        }
        let allRects = displays.map { $0.rect }
        var nearDisplay: Int? = nil
        for (i, d) in displays.enumerated() {
            let r = d.rect
            guard pt.y >= r.minY && pt.y <= r.maxY, pt.x >= r.maxX - 240 && pt.x <= r.maxX else { continue }
            let beyond = CGPoint(x: r.maxX + 4, y: pt.y)
            if !allRects.contains(where: { $0 != r && $0.contains(beyond) }) {
                nearDisplay = i
                break
            }
        }
        if let idx = nearDisplay {
            let now = Date()
            guard !wasNearRight || now.timeIntervalSince(lastCursorAt) >= 0.014 else { return }
            lastCursorAt = now
            wasNearRight = true
            forward(["t": "cursor", "x": pt.x, "y": pt.y, "near": true], to: idx)
        } else if wasNearRight {
            wasNearRight = false
            forward(["t": "cursor", "x": pt.x, "y": pt.y, "near": false])
        }
    }

    /// The pointer reached a panic zone (right edge or top-left corner).
    func panicHit(at pt: CGPoint, by who: String) {
        wasNearRight = false
        if on {
            forward(["t": "panic", "x": pt.x, "y": pt.y, "by": who])
        }
        sync(by: who, always: true)
    }

    /// While asking, lets mouse clicks reach the deck (to select text, scroll
    /// the answer, or click the input) and passes clicks everywhere else
    /// through to the desktop.
    func updateAskMouse() {
        guard !displays.isEmpty else { return }
        let d = displays[0]
        let mouse = NSEvent.mouseLocation
        let primaryHeight = NSScreen.screens.first?.frame.height ?? 0
        let pt = CGPoint(x: mouse.x, y: primaryHeight - mouse.y)
        if !asking && !steering && !carding {
            if !d.window.ignoresMouseEvents { d.window.ignoresMouseEvents = true }
            if on && !lockAvailable && !stopped {
                let (hitRight, cornerOn) = withKeeper { ($0.edgeOn && $0.inRightEdge(pt), $0.cornerOn) }
                if cornerOn && Keeper.inCorner(pt) {
                    writeStop("the pointer is in the top-left corner")
                    panicHit(at: pt, by: "corner")
                } else if hitRight {
                    writeStop("the pointer is at the right edge")
                    panicHit(at: pt, by: "right-edge")
                } else {
                    cursorMoved(pt)
                }
            }
            return
        }
        guard let deck = d.deck else {
            if !d.window.ignoresMouseEvents { d.window.ignoresMouseEvents = true }
            return
        }
        let inside = deck.insetBy(dx: -8, dy: -8).contains(pt)
        let ignore = !inside
        if d.window.ignoresMouseEvents != ignore {
            d.window.ignoresMouseEvents = ignore
        }
    }

    /// Gives the keyboard back to the app in front, unless the person still
    /// has something open here to type in.
    func giveBackKeys() {
        guard !asking, !steering, !carding, !displays.isEmpty else { return }
        displays[0].window.letGoOfKeys()
    }

    /// Steer: Waldo is paused (the tap paused him), and the line opens with
    /// the keyboard, so the person can type a note for the AI.
    func openSteer() {
        guard on, !asking, !carding, !stopped, !displays.isEmpty, displays[0].ready else {
            sync(by: "the person")
            return
        }
        if !steering { steerPaused = pauseInForce() }
        steering = true
        sync(by: "the person", always: true)
        updateHold()
        let d = displays[0]
        d.window.takeKeys(d.web)
        forward(["t": "steer-open"], to: 0)
        updateAskMouse()
    }

    /// The line closes. With a note, it goes in the queue and Waldo plays.
    /// Without one, a pause that Steer started ends too.
    func closeSteer(_ text: String?) {
        guard steering else { return }
        steering = false
        let sent = text.map { writeSteer($0) } ?? false
        if sent {
            say("steered")
            if pauseInForce() { play() }
        } else if steerPaused && pauseInForce() {
            play()
        }
        steerPaused = false
        giveBackKeys()
        forward(["t": "steer-close", "sent": sent], to: 0)
        updateAskMouse()
        updateHold()
        sync(by: "the person", always: true)
    }

    /// A card opens over the bar, with the keyboard, and nothing is held
    /// until the person answers it.
    func openCard(_ msg: [String: Any]) {
        if steering { closeSteer(nil) }
        if !on { begin(nil, drive: false) }
        guard !displays.isEmpty else { return }
        carding = true
        updateHold()
        let d = displays[0]
        d.window.takeKeys(d.web)
        forward(msg, to: 0)
        updateAskMouse()
    }

    func closeCard() {
        guard carding else { return }
        carding = false
        giveBackKeys()
        forward(["t": "card-close"], to: 0)
        updateAskMouse()
        updateHold()
    }

    func deliverAsk() {
        guard !displays.isEmpty, displays[0].ready, var req = askRequest else { return }
        let d = displays[0]
        let b = bypassInForce()
        bypassed = b
        req["bypass"] = b
        req["maxHeight"] = Int(d.visible.height * 0.62)
        forward(req, to: 0)
        for i in 1..<displays.count { forward(["t": "end"], to: i) }
        d.window.takeKeys(d.web)
        followPick()
        updateAskMouse()
    }

    func currentPickSig(path: String) -> String {
        let a = (!path.isEmpty ? (try? String(contentsOfFile: path, encoding: .utf8)) : nil)?
            .trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        let p = !home.isEmpty ? ((try? String(contentsOfFile: providersFile(), encoding: .utf8)) ?? "") : ""
        return "\(a)|\(p)"
    }

    /// Reads the person's pick of AI, model, and thinking while the box is open.
    func followPick() {
        follow?.invalidate()
        follow = nil
        guard let req = askRequest else { return }
        let path = (req["pick"] as? String) ?? ""
        shownPlan = (req["plan"] as? String) ?? ""
        lastPickSig = currentPickSig(path: path)
        follow = Timer.scheduledTimer(withTimeInterval: 0.4, repeats: true) { [weak self] _ in
            guard let self, self.asking else { return }
            let sig = self.currentPickSig(path: path)
            guard sig != self.lastPickSig else { return }
            self.lastPickSig = sig
            let id = (!path.isEmpty ? (try? String(contentsOfFile: path, encoding: .utf8)) : nil)?
                .trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
            var prefs: [String: Any] = [:]
            if !home.isEmpty,
               let data = FileManager.default.contents(atPath: providersFile()),
               let obj = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any] {
                prefs = obj
            }
            self.forward(["t": "picked", "agent": id, "prefs": prefs], to: 0)
        }
    }

    /// control-option-W while the box is open brings it forward, with the
    /// keyboard, instead of opening a second one.
    func focusOnSignal() {
        signal(SIGUSR1, SIG_IGN)
        let source = DispatchSource.makeSignalSource(signal: SIGUSR1, queue: .main)
        source.setEventHandler { [weak self] in
            guard let self, !self.displays.isEmpty else { return }
            let d = self.displays[0]
            if self.asking {
                d.window.takeKeys(d.web)
                self.forward(["t": "focus"], to: 0)
            } else {
                d.window.orderFrontRegardless()
            }
        }
        source.resume()
        focusSignal = source
    }

    func handle(_ line: String) {
        guard let data = line.data(using: .utf8),
              let msg = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any],
              let t = msg["t"] as? String else { return }
        lastMessage = Date()
        switch t {
        case "ask":
            timer?.invalidate()
            timer = nil
            asking = true
            carding = false
            taskRunning = false
            pendingRun = nil
            pendingSteps.removeAll()
            on = false
            driving = false
            gateOpen = false
            updateHold()
            for d in displays { d.window.orderFrontRegardless() }
            askRequest = msg
            deliverAsk()
        case "run":
            asking = false
            taskRunning = true
            askRequest = nil
            follow?.invalidate()
            follow = nil
            updateAskMouse()
            giveBackKeys()
            pendingRun = msg
            pendingSteps.removeAll()
            driverRun = (msg["driver"] as? Bool) == true
            begin(nil, drive: !driverRun)
            if !displays.isEmpty && displays[0].ready {
                forward(msg, to: 0)
            }
        case "step":
            if pendingSteps.count < 60 { pendingSteps.append(msg) }
            if on && !displays.isEmpty && displays[0].ready {
                forward(msg, to: 0)
            }
        case "act":
            begin(msg["text"] as? String, drive: true)
            forward(msg)
        case "show":
            begin(msg["text"] as? String, drive: true)
        case "waiting":
            // A call waits for play: Waldo shows, paused, so the button is there.
            if !on { begin(nil, drive: false) }
            sync(by: nil)
        case "touch":
            // The model looks: Waldo shows, and holds nothing until he acts.
            if ["see", "run"].contains((msg["tool"] as? String) ?? ""), !on, !stopInForce() { begin(nil, drive: false) }
            if on { forward(msg) }
        case "result", "idle":
            if on { forward(msg) }
        case "capture":
            shoot(msg)
        case "veil":
            let hide = (msg["on"] as? Bool) ?? false
            for d in displays { d.window.alphaValue = hide ? 0 : 1 }
            CATransaction.flush()
            // A frame or two for the window server to draw the screen without it.
            DispatchQueue.main.asyncAfter(deadline: .now() + (hide ? 0.05 : 0)) { say(hide ? "veiled" : "unveiled") }
        case "library":
            if asking { forward(msg, to: 0) }
        case "card":
            openCard(msg)
        case "card-close":
            closeCard()
        case "gate":
            gateOpen = (msg["on"] as? Bool) ?? false
            if gateOpen && steering { closeSteer(nil) }
            updateHold()
            if on { forward(msg) }
            say(gateOpen ? "gate on" : "gate off")
        case "end":
            end()
        default:
            break
        }
    }

    func begin(_ text: String?, drive: Bool) {
        timer?.invalidate()
        timer = nil
        asking = false
        giveBackKeys()
        follow?.invalidate()
        follow = nil
        updateAskMouse()
        if drive { driving = true }
        if !on {
            on = true
            for d in displays { d.window.orderFrontRegardless() }
        }
        forward(showMessage(text))
        sync(by: nil, always: true)
    }

    /// Reads the pause, stop, and bypass switches, and shows what they say.
    /// Called every tick, so a switch thrown in the menu bar or a terminal shows too.
    func sync(by who: String?, always: Bool = false) {
        let p = pauseInForce(), h = stopInForce(), b = bypassInForce()
        let changed = p != paused || h != stopped || b != bypassed
        if h && !stopped { stoppedAt = Date() }
        if let who {
            if h != stopped || p != paused {
                say(h && !stopped ? "stopped \(who)" : p && !paused ? "paused \(who)" : "played \(who)")
            }
            if b != bypassed {
                say(b ? "bypassed on \(who)" : "bypassed off \(who)")
            }
        }
        paused = p
        stopped = h
        bypassed = b
        guard changed || always else { return }
        updateHold()
        if on || asking { forward(["t": "state", "paused": p, "stopped": h, "bypass": b]) }
    }

    /// Takes one of Waldo's screenshots with this app's windows left out.
    func shoot(_ msg: [String: Any]) {
        let id = (msg["id"] as? NSNumber)?.intValue ?? 0
        let num = { (k: String) in (msg[k] as? NSNumber)?.intValue ?? 0 }
        guard let asked = msg["path"] as? String, let path = shotPath(asked, home: home), num("w") > 0, num("h") > 0 else {
            say("captured \(id) error a capture needs w, h, and a path of Waldo's own")
            return
        }
        // He never looks without being on screen.
        if !on && !asking { begin(nil, drive: false) }
        var rect: CGRect?
        if let r = msg["rect"] as? [NSNumber], r.count == 4 {
            rect = CGRect(x: r[0].doubleValue, y: r[1].doubleValue, width: r[2].doubleValue, height: r[3].doubleValue)
        }
        if on {
            // The shot in global points, so each page can tell whether it was
            // shot and where: Waldo takes it with his camera.
            let bounds = CGDisplayBounds(CGDirectDisplayID(num("display")))
            let shot = rect.map { CGRect(x: bounds.minX + $0.minX, y: bounds.minY + $0.minY, width: $0.width, height: $0.height) } ?? bounds
            var m: [String: Any] = ["t": "shutter"]
            if shot.width > 0 && shot.height > 0 {
                m["x"] = shot.minX
                m["y"] = shot.minY
                m["w"] = shot.width
                m["h"] = shot.height
            }
            forward(m)
        }
        capture(display: CGDirectDisplayID(num("display")), rect: rect, width: num("w"), height: num("h"),
                cursor: (msg["cursor"] as? Bool) ?? false, path: path) { error in
            DispatchQueue.main.async { say(error.map { "captured \(id) error \($0)" } ?? "captured \(id) ok") }
        }
    }

    func end() {
        timer?.invalidate()
        timer = nil
        follow?.invalidate()
        follow = nil
        let wasShown = on || asking
        asking = false
        steering = false
        steerPaused = false
        carding = false
        taskRunning = false
        driverRun = false
        pendingRun = nil
        pendingSteps.removeAll()
        on = false
        driving = false
        gateOpen = false
        giveBackKeys()
        updateAskMouse()
        updateHold()
        guard wasShown else { return }
        let held = withKeeper { k in
            defer { k.held = 0 }
            return k.held
        }
        say("ended held=\(held)")
        forward(["t": "end"])
        timer = Timer.scheduledTimer(withTimeInterval: 0.5, repeats: false) { [weak self] _ in
            guard let self, !self.on, !self.asking else { return }
            for d in self.displays { d.window.orderOut(nil) }
        }
    }

    func tick() {
        // Waldo is gone: so is the helper.
        if getppid() == 1 { exit(0) }
        updateAskMouse()
        if asking { sync(by: "elsewhere") }
        guard on else { return }
        sync(by: "elsewhere")
        if withKeeper({ $0.holding }) && sessionAway() {
            away = true
            updateHold()
        }
        hear()
        // Paused, Waldo stays on screen until play: his calls are waiting.
        // Stopped, he stays a minute, with play to hand, then goes.
        if paused || steering || carding { return }
        if stopped {
            if Date().timeIntervalSince(stoppedAt) > 60 { end() }
            return
        }
        // While a task in `waldo do` is running, keep the bar and glove on screen.
        if taskRunning {
            guard driverRun, !gateOpen else { return }
            let quiet = Date().timeIntervalSince(lastMessage)
            if quiet > 300 {
                end()
            } else if driving && quiet > idleSeconds {
                driving = false
                updateHold()
                forward(showMessage(nil))
            }
            return
        }
        if !gateOpen && Date().timeIntervalSince(lastMessage) > idleSeconds { end() }
    }

    /// What the agent says, written to the say file by `waldo do`, shown as
    /// Waldo's own words.
    func hear() {
        guard !sayPath.isEmpty,
              let changed = (try? FileManager.default.attributesOfItem(atPath: sayPath))?[.modificationDate] as? Date,
              changed != saidAt else { return }
        saidAt = changed
        guard let data = FileManager.default.contents(atPath: sayPath),
              let msg = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any],
              let text = msg["text"] as? String, !text.isEmpty else { return }
        forward(["t": "say", "text": text])
    }

    func blocked() {
        let now = Date()
        guard on, now.timeIntervalSince(lastNudge) > 0.9 else { return }
        lastNudge = now
        forward(["t": "blocked"])
    }

    func userContentController(_ ucc: WKUserContentController, didReceive message: WKScriptMessage) {
        guard let body = message.body as? [String: Any], let t = body["t"] as? String,
              let i = displays.firstIndex(where: { $0.web === message.webView }) else { return }
        switch t {
        case "ready":
            displays[i].ready = true
            let r = displays[i].rect
            forward([
                "t": "screen",
                "x": r.minX,
                "y": r.minY,
                "w": r.width,
                "h": r.height,
                "main": displays[i].main,
                "dockBottom": Double(displays[i].dockBottom),
                "maxHeight": Int(displays[i].visible.height * 0.62),
                "initial": true,
            ], to: i)
            if on { forward(showMessage(nil), to: i) }
            if i == 0 {
                if asking {
                    deliverAsk()
                } else if let run = pendingRun {
                    forward(run, to: 0)
                    for s in pendingSteps { forward(s, to: 0) }
                }
            }
            if !announced && pagesReady {
                announced = true
                say("ready lock=\(lockAvailable ? "on" : "off")")
            }
            updateHold()
        case "landed":
            if let seq = (body["seq"] as? NSNumber)?.intValue { say("landed \(seq)") }
        case "control-rect":
            let n = { (k: String) in (body[k] as? NSNumber)?.doubleValue ?? 0 }
            let r = displays[i].rect
            displays[i].control = (body["shown"] as? Bool) == true
                ? CGRect(x: r.minX + n("x"), y: r.minY + n("y"), width: n("w"), height: n("h"))
                : nil
            let stop = body["stop"] as? [String: Any]
            let m = { (k: String) in (stop?[k] as? NSNumber)?.doubleValue ?? 0 }
            displays[i].stop = (stop?["shown"] as? Bool) == true
                ? CGRect(x: r.minX + m("x"), y: r.minY + m("y"), width: m("w"), height: m("h"))
                : nil
            let bypass = body["bypass"] as? [String: Any]
            let bp = { (k: String) in (bypass?[k] as? NSNumber)?.doubleValue ?? 0 }
            displays[i].bypass = (bypass?["shown"] as? Bool) == true
                ? CGRect(x: r.minX + bp("x"), y: r.minY + bp("y"), width: bp("w"), height: bp("h"))
                : nil
            let steer = body["steer"] as? [String: Any]
            let st = { (k: String) in (steer?[k] as? NSNumber)?.doubleValue ?? 0 }
            displays[i].steer = (steer?["shown"] as? Bool) == true
                ? CGRect(x: r.minX + st("x"), y: r.minY + st("y"), width: st("w"), height: st("h"))
                : nil
            if let deck = body["deck"] as? [String: Any] {
                let d = { (k: String) in (deck[k] as? NSNumber)?.doubleValue ?? 0 }
                let w = d("w"), h = d("h")
                displays[i].deck = (w > 0 && h > 0)
                    ? CGRect(x: r.minX + d("x"), y: r.minY + d("y"), width: w, height: h)
                    : nil
            } else {
                displays[i].deck = nil
            }
            updateAskMouse()
            let rects = displays.compactMap { $0.control }
            let stops = displays.compactMap { $0.stop }
            let bypasses = displays.compactMap { $0.bypass }
            let steers = displays.compactMap { $0.steer }
            withKeeper {
                $0.controlRects = $0.armed ? rects : []
                $0.stopRects = $0.armed ? stops : []
                $0.bypassRects = $0.armed ? bypasses : []
                $0.steerRects = $0.armed ? steers : []
            }
        case "bypass":
            toggleBypass("the user toggled bypass in the bar")
            sync(by: "the person", always: true)
        case "steer":
            closeSteer((body["text"] as? String) ?? "")
        case "steer-cancel":
            closeSteer(nil)
        case "card":
            // The person's answer, passed on as it is.
            guard carding, let answer = body["answer"] as? [String: Any],
                  let data = try? JSONSerialization.data(withJSONObject: answer),
                  let json = String(data: data, encoding: .utf8) else { return }
            closeCard()
            say("card \(json)")
        case "library":
            // The box's history and workflows panel: Waldo answers it.
            var req = body
            req.removeValue(forKey: "t")
            if let data = try? JSONSerialization.data(withJSONObject: req),
               let json = String(data: data, encoding: .utf8) {
                say("library \(json)")
            }
        case "pick":
            let agent = body["agent"] as? String
            let model = body["model"] as? String
            let thinking = body["thinking"] as? String
            savePick(agent: agent, model: model, thinking: thinking)
            if var req = askRequest {
                if let agent, !agent.isEmpty { req["agent"] = agent }
                if var list = req["providers"] as? [[String: Any]], let agent {
                    for idx in list.indices where (list[idx]["id"] as? String) == agent {
                        if let model, !model.isEmpty { list[idx]["model"] = model }
                        if let modelShort = body["modelShort"] as? String, !modelShort.isEmpty {
                            list[idx]["modelShort"] = modelShort
                        }
                        if let thinking, !thinking.isEmpty { list[idx]["thinking"] = thinking }
                    }
                    req["providers"] = list
                }
                let path = (req["pick"] as? String) ?? ""
                lastPickSig = currentPickSig(path: path)
                askRequest = req
            }
        case "submit":
            let text = ((body["text"] as? String) ?? "").replacingOccurrences(of: "\n", with: " ")
            if askMode {
                say("task \(text)")
                exit(0)
            }
            asking = false
            taskRunning = true
            askRequest = nil
            follow?.invalidate()
            follow = nil
            updateAskMouse()
            giveBackKeys()
            if !on {
                on = true
                for d in displays { d.window.orderFrontRegardless() }
            }
            driving = true
            updateHold()
            forward(showMessage(nil))
            sync(by: nil, always: true)
            say("task \(text)")
        case "cancel":
            say("cancel")
            if askMode {
                exit(0)
            }
            end()
        default:
            break
        }
    }
}

// MARK: - Listen: control-option-W anywhere asks Waldo

final class Listener {
    let waldo: String
    var run: Process?
    var hotKey: EventHotKeyRef?

    init(waldo: String) { self.waldo = waldo }

    func start() -> Bool {
        var spec = EventTypeSpec(eventClass: OSType(kEventClassKeyboard), eventKind: UInt32(kEventHotKeyPressed))
        InstallEventHandler(GetApplicationEventTarget(), { _, _, _ in
            DispatchQueue.main.async { listener?.pressed() }
            return noErr
        }, 1, &spec, nil, nil)
        let id = EventHotKeyID(signature: OSType(0x5741_4C44), id: 1)   // WALD
        return RegisterEventHotKey(UInt32(kVK_ANSI_W), UInt32(controlKey | optionKey), id, GetApplicationEventTarget(), 0, &hotKey) == noErr
    }

    /// One task at a time: a press while one runs does nothing.
    func pressed() {
        if let r = run, r.isRunning { return }
        let p = Process()
        p.executableURL = URL(fileURLWithPath: waldo)
        p.arguments = ["do"]
        do {
            try p.run()
            run = p
        } catch {
            say("could not start \(waldo): \(error.localizedDescription)")
        }
    }
}

var listener: Listener?

// MARK: - Self test

func runSelftest() -> Bool {
    var ok = true
    func check(_ name: String, _ got: Verdict, _ want: Verdict) {
        if got != want {
            print("FAIL \(name): got \(got), want \(want)")
            ok = false
        }
    }
    let mid = CGPoint(x: 500, y: 500)

    var k = Keeper()
    check("nothing is held while Waldo is off screen", k.decide(Facts(kind: .key, code: 0)), .pass)
    check("the corner is Waldo's own check while he is off screen", k.decide(Facts(kind: .moved, at: CGPoint(x: 1, y: 1))), .pass)

    k.armed = true
    k.holding = true
    check("Waldo's own keys pass", k.decide(Facts(kind: .key, ours: true, posted: true, code: 0)), .pass)
    check("Waldo's own clicks pass", k.decide(Facts(kind: .down, ours: true, posted: true, at: mid)), .pass)
    check("keys other apps post pass", k.decide(Facts(kind: .key, posted: true, code: 0)), .pass)
    check("the person's keys are held", k.decide(Facts(kind: .key, code: 0)), .hold)
    check("the person's clicks are held", k.decide(Facts(kind: .down, at: mid)), .hold)
    check("the person's right clicks are held", k.decide(Facts(kind: .down, button: 1, at: mid)), .hold)
    check("the person's scrolls are held", k.decide(Facts(kind: .scroll, at: mid)), .hold)
    check("drags with no press are held", k.decide(Facts(kind: .dragged, at: mid)), .hold)
    check("releases with no press are held", k.decide(Facts(kind: .up, at: mid)), .hold)
    check("the pointer still moves", k.decide(Facts(kind: .moved, at: mid)), .pass)
    check("modifier keys pass", k.decide(Facts(kind: .flags, code: 56)), .pass)

    check("esc pauses Waldo", k.decide(Facts(kind: .key, code: escKey)), .pause)
    check("after esc nothing is held", k.decide(Facts(kind: .key, code: 0)), .pass)
    check("the release of that esc reaches no app", k.decide(Facts(kind: .keyUp, code: escKey)), .hold)
    check("esc while not held is the person's own", k.decide(Facts(kind: .key, code: escKey)), .pass)

    k.armed = true
    k.holding = true
    k.controlRects = [CGRect(x: 600, y: 800, width: 80, height: 30)]
    check("a click beside the button is held", k.decide(Facts(kind: .down, at: CGPoint(x: 590, y: 810))), .hold)
    check("a real click on the button pauses Waldo", k.decide(Facts(kind: .down, at: CGPoint(x: 620, y: 810))), .toggle)
    check("its release reaches no app", k.decide(Facts(kind: .up, at: CGPoint(x: 620, y: 810))), .hold)
    check("paused, a click on the button plays him again", k.decide(Facts(kind: .down, at: CGPoint(x: 620, y: 810))), .toggle)
    check("that release reaches no app either", k.decide(Facts(kind: .up, at: CGPoint(x: 620, y: 810))), .hold)
    check("paused, other clicks are the person's own", k.decide(Facts(kind: .down, at: mid)), .pass)
    check("a click on the button that software posts does nothing", k.decide(Facts(kind: .down, posted: true, at: CGPoint(x: 620, y: 810))), .pass)

    k.armed = true
    k.holding = false
    k.stopRects = [CGRect(x: 690, y: 800, width: 70, height: 30)]
    check("paused, a real click on Stop stops Waldo", k.decide(Facts(kind: .down, at: CGPoint(x: 720, y: 810))), .stop)
    check("its release reaches no app", k.decide(Facts(kind: .up, at: CGPoint(x: 720, y: 810))), .hold)
    check("a click on Stop that software posts does nothing", k.decide(Facts(kind: .down, posted: true, at: CGPoint(x: 720, y: 810))), .pass)
    k.armed = false
    check("with Waldo gone from the screen, Stop is not there to click", k.decide(Facts(kind: .down, at: CGPoint(x: 720, y: 810))), .pass)
    k.stopRects = []

    k.armed = true
    k.holding = true
    k.bypassRects = [CGRect(x: 500, y: 800, width: 80, height: 30)]
    check("a real click on Bypass flips bypass mode", k.decide(Facts(kind: .down, at: CGPoint(x: 520, y: 810))), .bypass)
    check("its release reaches no app", k.decide(Facts(kind: .up, at: CGPoint(x: 520, y: 810))), .hold)
    check("toggling bypass keeps the hold in place", k.decide(Facts(kind: .down, at: mid)), .hold)
    check("a click on Bypass that software posts does nothing", k.decide(Facts(kind: .down, posted: true, at: CGPoint(x: 520, y: 810))), .pass)
    k.bypassRects = []

    k.armed = true
    k.holding = true
    check("the corner is just a place until the person turns it on", k.decide(Facts(kind: .moved, at: CGPoint(x: 1, y: 2))), .pass)
    check("so is the right edge", k.decide(Facts(kind: .moved, at: CGPoint(x: 1918, y: 500))), .pass)
    k.cornerOn = true
    k.edgeOn = true
    check("the corner stops Waldo and the move goes through", k.decide(Facts(kind: .moved, at: CGPoint(x: 1, y: 2))), .corner)
    check("after the corner nothing is held", k.decide(Facts(kind: .down, at: mid)), .pass)

    k.armed = true
    k.holding = true
    k.displayRects = [CGRect(x: 0, y: 0, width: 1920, height: 1080), CGRect(x: 1920, y: 0, width: 1920, height: 1080)]
    check("the seam between two displays does not stop Waldo", k.decide(Facts(kind: .moved, at: CGPoint(x: 1919, y: 500))), .pass)
    check("Waldo's own move at the right edge does not stop him", k.decide(Facts(kind: .moved, ours: true, posted: true, at: CGPoint(x: 3839, y: 500))), .pass)
    check("the outer right edge stops Waldo and the move goes through", k.decide(Facts(kind: .moved, at: CGPoint(x: 3838, y: 500))), .rightEdge)
    check("after the right edge nothing is held", k.decide(Facts(kind: .down, at: mid)), .pass)

    k.armed = true
    k.holding = true
    k.steerRects = [CGRect(x: 800, y: 800, width: 80, height: 30)]
    check("a real click on Steer opens the steering line", k.decide(Facts(kind: .down, at: CGPoint(x: 820, y: 810))), .steer)
    check("its release reaches no app", k.decide(Facts(kind: .up, at: CGPoint(x: 820, y: 810))), .hold)
    check("after Steer nothing is held", k.decide(Facts(kind: .key, code: 0)), .pass)
    check("a click on Steer that software posts does nothing", k.decide(Facts(kind: .down, posted: true, at: CGPoint(x: 820, y: 810))), .pass)
    k.steerRects = []

    k.armed = true
    k.holding = true
    k.cornerOn = false
    check("with the corner off, the corner is just a place", k.decide(Facts(kind: .moved, at: CGPoint(x: 1, y: 2))), .pass)
    k.edgeOn = false
    check("with the edge off, the edge is just a place", k.decide(Facts(kind: .moved, at: CGPoint(x: 3838, y: 500))), .pass)
    check("with both off, esc still pauses Waldo", k.decide(Facts(kind: .key, code: escKey)), .pause)

    var before = Keeper()
    before.armed = true
    _ = before.decide(Facts(kind: .key, code: 12))
    _ = before.decide(Facts(kind: .down, at: mid))
    before.holding = true
    check("a key pressed before the hold is let go", before.decide(Facts(kind: .keyUp, code: 12)), .pass)
    check("a key pressed during the hold is not", before.decide(Facts(kind: .keyUp, code: 13)), .hold)
    check("a drag begun before the hold goes on", before.decide(Facts(kind: .dragged, at: mid)), .pass)
    check("and ends", before.decide(Facts(kind: .up, at: mid)), .pass)
    check("a new press is held", before.decide(Facts(kind: .down, at: mid)), .hold)

    func rule(_ name: String, _ holds: Bool) {
        if !holds {
            print("FAIL \(name)")
            ok = false
        }
    }
    // Made, and never shown.
    _ = NSApplication.shared
    let panel = AskPanel(contentRect: CGRect(x: 0, y: 0, width: 10, height: 10), styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: true)
    rule("the overlay cannot take the keyboard while Waldo works", !panel.canBecomeKey)
    panel.allowKeys()
    rule("it can while the person types in it", panel.canBecomeKey)
    panel.letGoOfKeys()
    rule("it lets go once that closes", !panel.canBecomeKey && !panel.isVisible)

    rule("a screenshot goes where Waldo keeps his own", shotPath("/w/tmp/shot-12-0-out.jpg", home: "/w") == "/w/tmp/shot-12-0-out.jpg")
    for path in ["/etc/shot-12-0-out.jpg", "/w/tmp/../policy.json", "/w/tmp/x/shot-12-0-out.jpg", "/w/tmp/policy.json", "/w/policy.json", "shot-12-0-out.jpg", ""] {
        rule("and nowhere else: \(path)", shotPath(path, home: "/w") == nil)
    }
    var ends: [Int32] = [0, 0]
    rule("a socket from this user is let in", socketpair(AF_UNIX, SOCK_STREAM, 0, &ends) == 0 && sameUser(ends[0]))
    rule("something that is no socket is not", !sameUser(-1))

    rule("the box takes no click or key that Waldo's tools post", !AskPanel.takes(tag: agentTag) && AskPanel.takes(tag: 0))

    rule("the display stays on while Waldo works", Overlay.staysAwake(on: true, paused: false, stopped: false))
    rule("a pause lets the display sleep", !Overlay.staysAwake(on: true, paused: true, stopped: false))
    rule("a stop lets the display sleep", !Overlay.staysAwake(on: true, paused: false, stopped: true))
    rule("a finished task lets the display sleep", !Overlay.staysAwake(on: false, paused: false, stopped: false))
    let watcher = Overlay()
    watcher.updateAwake(true)
    rule("macOS is asked to keep the display on", watcher.awake != nil)
    watcher.updateAwake(false)
    rule("and is told when that is over", watcher.awake == nil)

    func checkScreen(_ name: String, _ got: ScreenChange, _ want: ScreenChange) {
        if got != want {
            print("FAIL \(name): got \(got), want \(want)")
            ok = false
        }
    }
    let s1 = ScreenSpec(displayID: 1, frame: CGRect(x: 0, y: 0, width: 1728, height: 1117), visibleFrame: CGRect(x: 0, y: 0, width: 1728, height: 1080), rect: CGRect(x: 0, y: 0, width: 1728, height: 1117), dockBottom: 0, main: true)
    let s1Dock = ScreenSpec(displayID: 1, frame: CGRect(x: 0, y: 0, width: 1728, height: 1117), visibleFrame: CGRect(x: 0, y: 68, width: 1728, height: 1012), rect: CGRect(x: 0, y: 0, width: 1728, height: 1117), dockBottom: 68, main: true)
    let s2 = ScreenSpec(displayID: 2, frame: CGRect(x: 1728, y: 0, width: 2560, height: 1440), visibleFrame: CGRect(x: 1728, y: 0, width: 2560, height: 1415), rect: CGRect(x: 1728, y: -323, width: 2560, height: 1440), dockBottom: 0, main: false)
    checkScreen("EDR headroom ramp with identical geometry is a no-op", classifyScreenChange(from: [s1], to: [s1]), .none)
    checkScreen("Dock auto-hide updates geometry in place", classifyScreenChange(from: [s1], to: [s1Dock]), .updateGeometry)
    checkScreen("connecting a second display triggers rebuild", classifyScreenChange(from: [s1], to: [s1, s2]), .rebuild)
    checkScreen("disconnecting a display triggers rebuild", classifyScreenChange(from: [s1, s2], to: [s1]), .rebuild)
    checkScreen("swapping primary display triggers rebuild", classifyScreenChange(from: [s1, s2], to: [
        ScreenSpec(displayID: 2, frame: s2.frame, visibleFrame: s2.visibleFrame, rect: s2.rect, dockBottom: 0, main: true),
        ScreenSpec(displayID: 1, frame: s1.frame, visibleFrame: s1.visibleFrame, rect: s1.rect, dockBottom: 0, main: false),
    ]), .rebuild)

    print(ok ? "selftest ok" : "selftest failed")
    return ok
}

// MARK: - Start

if selftest { exit(runSelftest() ? 0 : 1) }

// Waldo may be gone before the last line is written. That is no reason to stop drawing.
signal(SIGPIPE, SIG_IGN)

let app = NSApplication.shared
app.setActivationPolicy(.accessory)

/// The box and the listener belong to whoever started them. When that is
/// gone, so are they: nothing of Waldo's lingers on screen or on a hotkey.
func quitWithParent() {
    Timer.scheduledTimer(withTimeInterval: 1, repeats: true) { _ in
        if getppid() == 1 { exit(0) }
    }
}

if !listenFor.isEmpty {
    quitWithParent()
    listener = Listener(waldo: listenFor)
    guard listener?.start() == true else {
        say("control-option-W is taken by another app")
        exit(1)
    }
    app.run()
}

let overlay = Overlay()
// The tap runs even with the hold off: the bar's buttons and the stop zones need it.
overlay.lockAvailable = askMode ? false : startTap()
overlay.start()

/// Listens on a Unix socket so `waldo-mcp` can share the overlay that
/// `waldo do` already has on screen.
func startSocketServer(_ path: String) {
    unlink(path)
    let fd = Darwin.socket(AF_UNIX, SOCK_STREAM, 0)
    guard fd >= 0 else { return }
    var addr = sockaddr_un()
    addr.sun_family = sa_family_t(AF_UNIX)
    let bytes = Array(path.utf8)
    let maxLen = MemoryLayout.size(ofValue: addr.sun_path)
    guard bytes.count < maxLen else {
        Darwin.close(fd)
        return
    }
    withUnsafeMutablePointer(to: &addr.sun_path) { ptr in
        let raw = UnsafeMutableRawPointer(ptr).assumingMemoryBound(to: UInt8.self)
        for (i, b) in bytes.enumerated() { raw[i] = b }
        raw[bytes.count] = 0
    }
    let len = socklen_t(MemoryLayout<sockaddr_un>.size)
    let bound = withUnsafePointer(to: &addr) { ptr in
        ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sa in
            Darwin.bind(fd, sa, len)
        }
    }
    guard bound == 0, chmod(path, 0o600) == 0, Darwin.listen(fd, 8) == 0 else {
        Darwin.close(fd)
        return
    }
    Thread {
        while true {
            let client = Darwin.accept(fd, nil, nil)
            if client < 0 { continue }
            guard sameUser(client) else {
                Darwin.close(client)
                continue
            }
            DispatchQueue.main.async {
                let readyLine: String? = overlay.announced ? "ready lock=\(overlay.lockAvailable ? "on" : "off")\n" : nil
                socketLock.lock()
                socketClients.append(client)
                if let readyLine, let data = readyLine.data(using: .utf8) {
                    data.withUnsafeBytes { ptr in
                        if let base = ptr.baseAddress {
                            _ = Darwin.write(client, base, ptr.count)
                        }
                    }
                }
                socketLock.unlock()
            }
            Thread {
                var buf = [UInt8](repeating: 0, count: 4096)
                var pending = Data()
                while true {
                    let n = Darwin.read(client, &buf, buf.count)
                    if n <= 0 { break }
                    pending.append(contentsOf: buf[0..<n])
                    while let nl = pending.firstIndex(of: 0x0A) {
                        let lineData = pending.subdata(in: 0..<nl)
                        pending.removeSubrange(0...nl)
                        if let line = String(data: lineData, encoding: .utf8) {
                            DispatchQueue.main.async { overlay.handle(line) }
                        }
                    }
                }
                socketLock.lock()
                socketClients.removeAll { $0 == client }
                socketLock.unlock()
                Darwin.close(client)
            }.start()
        }
    }.start()
}

if !socketPath.isEmpty {
    startSocketServer(socketPath)
}

// One message per line from Waldo. When he goes, the helper lets go of the
// input at once, fades out, and quits.
let reader = Thread {
    while let line = readLine() {
        DispatchQueue.main.async { overlay.handle(line) }
    }
    if !askMode {
        DispatchQueue.main.async {
            if !socketPath.isEmpty { unlink(socketPath) }
            overlay.end()
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.6) { exit(0) }
        }
    }
}
reader.start()
app.run()
