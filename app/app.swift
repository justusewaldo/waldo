// Waldo.app: Waldo as an app you open. He lives in the menu bar. A click on
// him, control-option-W anywhere, or opening the app again brings up his
// box. Tasks run on an AI the person already has, with its own login: Claude
// Code first, then Antigravity. They can pick another AI, or add an API key
// of their own, in Settings. All of it goes through the waldo command inside
// the app. The app
// holds the macOS grants (Accessibility and Screen Recording), so every task
// it starts uses them. No terminal.
//
// app/build.sh builds it: this file, the welcome page (welcome.html) as the
// constant WELCOME, and the helpers in Contents/Helpers.

import AppKit
import Carbon.HIToolbox
import ServiceManagement
import WebKit

let helpers = Bundle.main.bundleURL.appendingPathComponent("Contents/Helpers")
let waldoPath = helpers.appendingPathComponent("waldo").path
let home = FileManager.default.homeDirectoryForCurrentUser
let state = home.appendingPathComponent("Library/Application Support/Waldo")
let stopFile = state.appendingPathComponent("STOP").path
let pauseFile = state.appendingPathComponent("PAUSE").path
let bypassFile = state.appendingPathComponent("BYPASS").path
let cornerOnFile = state.appendingPathComponent("CORNER_ON").path
let edgeOnFile = state.appendingPathComponent("EDGE_ON").path
let traceOnFile = state.appendingPathComponent("TRACE_ON").path
let logDir = home.appendingPathComponent("Library/Logs/Waldo")
/// Everything Waldo has done, one folder per session, run, and workflow, as
/// Claude Code keeps ~/.claude. WALDO_DATA moves it.
let dataDir: URL = {
    if let custom = ProcessInfo.processInfo.environment["WALDO_DATA"], !custom.isEmpty {
        return URL(fileURLWithPath: custom)
    }
    return home.appendingPathComponent(".waldo")
}()

/// The mark on every event Waldo's own tools post.
let agentTag: Int64 = 0x05C7_1A6E

/// True for a click made on a device, and not one that software posted.
func realClick(_ event: NSEvent?) -> Bool {
    guard let event, event.type == .leftMouseUp || event.type == .rightMouseUp, let cg = event.cgEvent else { return false }
    return cg.getIntegerValueField(.eventSourceUnixProcessID) == 0 && cg.getIntegerValueField(.eventSourceUserData) != agentTag
}

// MARK: - What the app checks

func canAct() -> Bool { AXIsProcessTrusted() }
func canSee() -> Bool { CGPreflightScreenCaptureAccess() }
func stopped() -> Bool { FileManager.default.fileExists(atPath: stopFile) }
func paused() -> Bool { FileManager.default.fileExists(atPath: pauseFile) }
/// The switch that this menu throws.
func bypassed() -> Bool { FileManager.default.fileExists(atPath: bypassFile) }
/// Bypass is on for what runs now: by the switch, by WALDO_BYPASS, or for one
/// task that was started with --bypass.
func bypassNow() -> Bool {
    let set = (ProcessInfo.processInfo.environment["WALDO_BYPASS"] ?? "").trimmingCharacters(in: .whitespaces).lowercased()
    return bypassed() || ["1", "on", "true", "yes"].contains(set) || currentTask()?.bypass == true
}
func cornerStopOn() -> Bool { FileManager.default.fileExists(atPath: cornerOnFile) }
func edgeStopOn() -> Bool { FileManager.default.fileExists(atPath: edgeOnFile) }
func tracesOn() -> Bool { FileManager.default.fileExists(atPath: traceOnFile) }

/// A saved workflow, as `waldo workflow` keeps it: a folder in
/// ~/.waldo/workflows with its workflow.json.
struct SavedWorkflow {
    let name: String
    let task: String
    let saved: Double
}

func savedWorkflows() -> [SavedWorkflow] {
    let folder = dataDir.appendingPathComponent("workflows")
    let names = (try? FileManager.default.contentsOfDirectory(atPath: folder.path)) ?? []
    let list: [SavedWorkflow] = names.compactMap { name in
        let file = folder.appendingPathComponent(name).appendingPathComponent("workflow.json")
        guard let data = try? Data(contentsOf: file),
              let w = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any],
              let title = w["name"] as? String, let task = w["task"] as? String, !task.isEmpty else { return nil }
        return SavedWorkflow(name: title, task: task, saved: (w["saved"] as? NSNumber)?.doubleValue ?? 0)
    }
    return list.sorted { $0.saved == $1.saved ? $0.name < $1.name : $0.saved < $1.saved }
}

/// The one task running now, as `waldo do` tells it in task.json: its
/// process, the agent's process group while a run is in flight, and the
/// box while it is open. Nil when there is none, or its process is gone.
struct TaskNow {
    let pid: pid_t
    let group: pid_t?
    let box: pid_t?
    let state: String
    /// Another app's AI drives this task, over MCP. Its name, for the menu.
    let driver: String?
    /// The task was started with bypass on, whatever the switch says.
    let bypass: Bool
}

func alive(_ pid: pid_t) -> Bool { pid > 1 && (kill(pid, 0) == 0 || errno == EPERM) }

func currentTask() -> TaskNow? {
    guard let data = try? Data(contentsOf: state.appendingPathComponent("task.json")),
          let v = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any],
          let pid = (v["pid"] as? NSNumber)?.int32Value, alive(pid) else { return nil }
    return TaskNow(pid: pid, group: (v["group"] as? NSNumber)?.int32Value,
                   box: (v["box"] as? NSNumber)?.int32Value, state: (v["state"] as? String) ?? "",
                   driver: v["driver"] as? String,
                   bypass: (v["bypass"] as? Bool) == true)
}

/// A selectable model for a provider.
struct ModelChoice: Equatable {
    let id: String
    let label: String
    let note: String
    let thinkingLevels: [String]
}

/// An AI a task can run on, as the waldo command reports it.
struct AI: Equatable {
    /// claude, gemini, opencode, codex, grok, groq, openrouter, or custom ACP id.
    let id: String
    /// Claude, Gemini, OpenCode, ChatGPT, Grok, Groq, or OpenRouter.
    let brand: String
    /// The runner name: Claude Code, Claude API, Antigravity CLI, OpenCode, etc.
    let name: String
    /// The plan or key badge: Claude, Google AI, OpenAI key, Groq key, etc.
    let plan: String
    /// Ready for a task: a key, or a command that is not signed out.
    let found: Bool
    let hasKey: Bool
    /// Its command is installed. With `found` false, `readyError` says what is wrong.
    let hasCli: Bool
    let interface: String
    let discoverySource: String
    let readyError: String?
    let model: String
    let modelLabel: String
    let thinking: String
    let thinkingLabel: String
    let thinkingLevels: [String]
    let models: [ModelChoice]
    let url: String
    let keyUrl: String
}

/// Fast non-blocking TCP probe (60ms) to check whether a loopback proxy port is listening.
func tcpListening(host: String, port: UInt16) -> Bool {
    let isV6 = host.contains(":")
    let fd = Darwin.socket(isV6 ? AF_INET6 : AF_INET, SOCK_STREAM, 0)
    guard fd >= 0 else { return false }
    defer { Darwin.close(fd) }
    let flags = fcntl(fd, F_GETFL, 0)
    _ = fcntl(fd, F_SETFL, flags | O_NONBLOCK)
    var res: Int32 = -1
    if isV6 {
        var addr = sockaddr_in6()
        addr.sin6_family = sa_family_t(AF_INET6)
        addr.sin6_port = port.bigEndian
        _ = inet_pton(AF_INET6, "::1", &addr.sin6_addr)
        res = withUnsafePointer(to: &addr) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                Darwin.connect(fd, $0, socklen_t(MemoryLayout<sockaddr_in6>.size))
            }
        }
    } else {
        var addr = sockaddr_in()
        addr.sin_family = sa_family_t(AF_INET)
        addr.sin_port = port.bigEndian
        _ = inet_pton(AF_INET, "127.0.0.1", &addr.sin_addr)
        res = withUnsafePointer(to: &addr) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                Darwin.connect(fd, $0, socklen_t(MemoryLayout<sockaddr_in>.size))
            }
        }
    }
    if res == 0 { return true }
    if errno != EINPROGRESS { return false }
    var pfd = pollfd(fd: fd, events: Int16(POLLOUT), revents: 0)
    guard Darwin.poll(&pfd, 1, 60) > 0 else { return false }
    var err: Int32 = 0
    var len = socklen_t(MemoryLayout<Int32>.size)
    getsockopt(fd, SOL_SOCKET, SO_ERROR, &err, &len)
    return err == 0
}

/// Parses a loopback host and port from a proxy URL. Returns nil for remote proxies.
func parseLoopbackProxy(_ raw: String) -> (String, UInt16)? {
    let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !trimmed.isEmpty else { return nil }
    let afterScheme: Substring
    if let range = trimmed.range(of: "://") {
        afterScheme = trimmed[range.upperBound...]
    } else {
        afterScheme = trimmed[...]
    }
    let authority = afterScheme.split(separator: "/", maxSplits: 1).first ?? ""
    let hostPort = authority.split(separator: "@").last ?? authority
    guard !hostPort.isEmpty else { return nil }
    let host: String
    let portStr: String
    if hostPort.hasPrefix("["), let close = hostPort.firstIndex(of: "]") {
        host = String(hostPort[hostPort.index(after: hostPort.startIndex)..<close])
        let after = hostPort[hostPort.index(after: close)...]
        guard after.hasPrefix(":") else { return nil }
        portStr = String(after.dropFirst())
    } else if let colon = hostPort.lastIndex(of: ":") {
        host = String(hostPort[..<colon])
        portStr = String(hostPort[hostPort.index(after: colon)...])
    } else {
        return nil
    }
    guard let port = UInt16(portStr) else { return nil }
    let low = host.lowercased()
    if low == "127.0.0.1" || low == "localhost" { return ("127.0.0.1", port) }
    if low == "::1" { return ("::1", port) }
    return nil
}

/// Returns a child-process environment with PATH set and any dead loopback proxy
/// or stale/ephemeral sandbox CA cert variables removed. Live proxies stay intact.
func sanitizedEnv(path: String) -> [String: String] {
    var env = ProcessInfo.processInfo.environment
    env["PATH"] = path
    let proxyVars = ["HTTP_PROXY", "HTTPS_PROXY", "http_proxy", "https_proxy", "ALL_PROXY", "all_proxy"]
    let caVars = [
        "SSL_CERT_FILE", "NODE_EXTRA_CA_CERTS", "CURL_CA_BUNDLE", "REQUESTS_CA_BUNDLE",
        "AWS_CA_BUNDLE", "GIT_SSL_CAINFO", "GRPC_DEFAULT_SSL_ROOTS_FILE_PATH", "PIP_CERT", "npm_config_cafile",
    ]
    var probeCache: [String: Bool] = [:]
    var hadDeadProxy = false
    for key in proxyVars {
        guard let val = env[key], let (host, port) = parseLoopbackProxy(val) else { continue }
        let cacheKey = "\(host):\(port)"
        let alive = probeCache[cacheKey] ?? tcpListening(host: host, port: port)
        probeCache[cacheKey] = alive
        if !alive {
            env.removeValue(forKey: key)
            hadDeadProxy = true
        }
    }
    for key in caVars {
        guard let raw = env[key] else { continue }
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { continue }
        let exists = FileManager.default.fileExists(atPath: trimmed)
        let low = trimmed.lowercased()
        let isTemp = low.hasPrefix("/var/folders/") || low.hasPrefix("/private/var/folders/")
            || low.hasPrefix("/tmp/") || low.hasPrefix("/private/tmp/")
        let ephemeral = isTemp && (low.contains("proxy_cert") || low.contains("proxy-cert") || low.contains("mitm"))
        if !exists || (hadDeadProxy && ephemeral) {
            env.removeValue(forKey: key)
        }
    }
    return env
}

/// What Waldo has from macOS, and the AI his tasks run on.
struct Grants: Equatable {
    var act = false
    var see = false
    /// The AI tasks run on: the one picked, or else the first one ready.
    var agent: String? = nil
    var ais: [AI] = []
    /// Waldo has looked at which AIs are here and signed in, at least once.
    var looked = false
    /// What Waldo has spent on the person's own Gemini key this month, against his limit.
    var spend = ""
    var ready: Bool { act && see && agent != nil }
}

/// Runs the bundled `waldo` CLI with a hard wall-clock timeout so no subprocess
/// can ever wedge `Waldo.app` or permanently stall background grant checks.
/// `input` goes to its stdin: a key never goes in the arguments, which any
/// program on the Mac can read.
func runWaldoCapture(_ args: [String], path: String, timeout: TimeInterval, mergeStderr: Bool = false, input: String? = nil) -> (Int32, Data)? {
    let p = Process()
    p.executableURL = URL(fileURLWithPath: waldoPath)
    p.arguments = args
    p.environment = sanitizedEnv(path: path)
    let out = Pipe()
    p.standardOutput = out
    p.standardError = mergeStderr ? out : FileHandle.nullDevice
    if let input {
        // Written and closed before the start. A key fits in the pipe.
        let pipe = Pipe()
        pipe.fileHandleForWriting.write(Data((input + "\n").utf8))
        pipe.fileHandleForWriting.closeFile()
        p.standardInput = pipe
    }

    let exited = DispatchSemaphore(value: 0)
    p.terminationHandler = { _ in exited.signal() }

    guard (try? p.run()) != nil else { return nil }

    let lock = NSLock()
    var captured = Data()
    let readDone = DispatchSemaphore(value: 0)
    DispatchQueue.global(qos: .utility).async {
        let data = out.fileHandleForReading.readDataToEndOfFile()
        lock.lock()
        captured = data
        lock.unlock()
        readDone.signal()
    }

    if exited.wait(timeout: .now() + timeout) == .timedOut {
        let pid = p.processIdentifier
        p.terminate()
        if exited.wait(timeout: .now() + 0.25) == .timedOut {
            kill(pid, SIGKILL)
            _ = exited.wait(timeout: .now() + 0.25)
        }
        _ = readDone.wait(timeout: .now() + 0.25)
        return nil
    }

    _ = readDone.wait(timeout: .now() + 0.5)
    lock.lock()
    let result = captured
    lock.unlock()
    return (p.terminationStatus, result)
}

/// Asks the waldo command, in a fresh process. macOS does not tell a running
/// app about a grant given after it started, and Screen Recording in
/// particular stays off for it until it reopens. A new process sees the
/// grant at once, and it is the app's grant: macOS counts the app as
/// responsible for every process it starts.
///
/// With `cachedOnly == true`, passes `--cached` so live macOS grants are checked
/// in <20 ms with zero ACP/CLI subprocess probes (safe on the main thread).
func readGrants(path: String, cachedOnly: Bool = false) -> Grants {
    let fallback = Grants(act: canAct(), see: canSee(), agent: findAI(path: path))
    let args = cachedOnly ? ["status", "--json", "--cached"] : ["status", "--json"]
    let timeout: TimeInterval = cachedOnly ? 3.0 : 18.0
    guard let (_, data) = runWaldoCapture(args, path: path, timeout: timeout),
          let v = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any] else { return fallback }
    let ais = ((v["agents"] as? [[String: Any]]) ?? []).compactMap { a -> AI? in
        guard let id = a["id"] as? String else { return nil }
        let rawModels = (a["models"] as? [[String: Any]]) ?? []
        let models = rawModels.compactMap { m -> ModelChoice? in
            guard let mid = m["id"] as? String else { return nil }
            let mLevels = (m["thinking_levels"] as? [String]) ?? []
            return ModelChoice(id: mid,
                               label: (m["label"] as? String) ?? mid,
                               note: (m["note"] as? String) ?? "",
                               thinkingLevels: mLevels)
        }
        return AI(id: id,
                  brand: (a["brand"] as? String) ?? id,
                  name: (a["name"] as? String) ?? id,
                  plan: (a["plan"] as? String) ?? "",
                  found: a["path"] is String,
                  hasKey: (a["has_key"] as? Bool) ?? false,
                  hasCli: (a["has_cli"] as? Bool) ?? false,
                  interface: (a["interface"] as? String) ?? "cli_stream",
                  discoverySource: (a["discovery_source"] as? String) ?? "fallback",
                  readyError: a["ready_error"] as? String,
                  model: (a["model"] as? String) ?? "",
                  modelLabel: (a["model_label"] as? String) ?? "",
                  thinking: (a["thinking"] as? String) ?? "off",
                  thinkingLabel: (a["thinking_label"] as? String) ?? "Off",
                  thinkingLevels: (a["thinking_levels"] as? [String]) ?? [],
                  models: models,
                  url: (a["url"] as? String) ?? "",
                  keyUrl: (a["key_url"] as? String) ?? "")
    }
    return Grants(act: (v["accessibility"] as? Bool) ?? false,
                  see: (v["screen_recording"] as? Bool) ?? false,
                  agent: v["agent"] as? String,
                  ais: ais,
                  looked: (v["looked"] as? Bool) ?? true,
                  spend: (v["spend"] as? String) ?? "")
}

/// Where the app writes what it last saw, so `waldo status` can say how the app is doing.
func record(_ g: Grants) {
    let f = ISO8601DateFormatter()
    let v: [String: Any] = ["accessibility": g.act, "screen_recording": g.see, "agent": g.agent != nil,
                            "agent_id": g.agent ?? NSNull(), "ready": g.ready,
                            "checked": f.string(from: Date()), "app": Bundle.main.bundlePath]
    if let data = try? JSONSerialization.data(withJSONObject: v) {
        try? data.write(to: state.appendingPathComponent("app.json"), options: .atomic)
    }
}

/// The user's PATH as their login shell has it. An app opened from Finder
/// starts with a bare one, and agents call tools such as git.
func loginPath() -> String {
    let fallback = "\(home.path)/.local/bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin"
    let shell = ProcessInfo.processInfo.environment["SHELL"] ?? "/bin/zsh"
    let p = Process()
    p.executableURL = URL(fileURLWithPath: shell)
    p.arguments = ["-ilc", "printf '__WALDO__%s__WALDO__' \"$PATH\""]
    let out = Pipe()
    p.standardOutput = out
    p.standardError = FileHandle.nullDevice
    p.standardInput = FileHandle.nullDevice
    guard (try? p.run()) != nil else { return fallback }
    let deadline = Date().addingTimeInterval(4)
    while p.isRunning && Date() < deadline { usleep(50_000) }
    if p.isRunning { p.terminate(); return fallback }
    let text = String(data: out.fileHandleForReading.readDataToEndOfFile(), encoding: .utf8) ?? ""
    guard let a = text.range(of: "__WALDO__"), let b = text.range(of: "__WALDO__", range: a.upperBound..<text.endIndex) else { return fallback }
    let path = String(text[a.upperBound..<b.lowerBound])
    return path.isEmpty ? fallback : "\(path):\(fallback)"
}

/// The first AI installed, for when the waldo command cannot say: Claude
/// Code, Antigravity CLI, OpenCode, or Codex, where their installers put them.
func findAI(path: String) -> String? {
    let places = path.split(separator: ":").map(String.init) + [
        "\(home.path)/.local/bin",
        "\(home.path)/.claude/local",
        "\(home.path)/.opencode/bin",
        "/opt/homebrew/bin",
        "/usr/local/bin",
    ]
    for (id, command) in [("claude", "claude"), ("gemini", "agy"), ("opencode", "opencode"), ("codex", "codex")] {
        if places.contains(where: { FileManager.default.isExecutableFile(atPath: "\($0)/\(command)") }) { return id }
    }
    return nil
}

/// Runs the waldo command inside the app and waits up to `timeout`.
@discardableResult
func waldo(_ args: [String], path: String? = nil, timeout: TimeInterval = 15.0) -> Int32 {
    runWaldoCapture(args, path: path ?? app.path, timeout: timeout)?.0 ?? -1
}

/// Runs the waldo command inside the app, waits up to `timeout`, and returns what it printed.
func waldoOutput(_ args: [String], path: String? = nil, timeout: TimeInterval = 15.0, input: String? = nil) -> (Int32, String) {
    guard let (code, data) = runWaldoCapture(args, path: path ?? app.path, timeout: timeout, mergeStderr: true, input: input) else {
        return (-1, "")
    }
    return (code, String(data: data, encoding: .utf8)?.trimmingCharacters(in: .whitespacesAndNewlines) ?? "")
}

// MARK: - The welcome window: what Waldo needs, and how to give it

final class Welcome: NSObject, WKScriptMessageHandler {
    let window: NSWindow
    let web: WKWebView
    var onAsk: () -> Void

    init(onAsk: @escaping () -> Void) {
        self.onAsk = onAsk
        window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 760, height: 770),
                          styleMask: [.titled, .closable, .miniaturizable, .fullSizeContentView],
                          backing: .buffered, defer: false)
        window.titlebarAppearsTransparent = true
        window.titleVisibility = .hidden
        window.isMovableByWindowBackground = true
        window.title = "Welcome to Waldo"
        window.isReleasedWhenClosed = false
        let config = WKWebViewConfiguration()
        web = WKWebView(frame: window.contentRect(forFrameRect: window.frame), configuration: config)
        super.init()
        config.userContentController.add(self, name: "waldo")
        web.setValue(false, forKey: "drawsBackground")
        web.autoresizingMask = [.width, .height]
        web.loadHTMLString(WELCOME, baseURL: nil)
        window.contentView = web
        window.center()
    }

    func show() {
        NSApp.activate(ignoringOtherApps: true)
        window.makeKeyAndOrderFront(nil)
        report()
        app.check(force: true)
    }

    var visible: Bool { window.isVisible }

    /// What is granted now, for the page to show. The app's listener calls
    /// this after every check, so a switch flipped in System Settings shows
    /// here within a second or two.
    func report() {
        let g = app.grants
        let login = SMAppService.mainApp.status == .enabled
        let ais: [[String: Any]] = g.ais.map { ai in
            [
                "id": ai.id,
                "brand": ai.brand,
                "name": ai.name,
                "plan": ai.plan,
                "found": ai.found,
                "hasKey": ai.hasKey,
                "hasCli": ai.hasCli,
                "interface": ai.interface,
                "discoverySource": ai.discoverySource,
                "readyError": ai.readyError ?? NSNull(),
                "model": ai.model,
                "modelLabel": ai.modelLabel,
                "thinking": ai.thinking,
                "thinkingLabel": ai.thinkingLabel,
                "thinkingLevels": ai.thinkingLevels,
                "models": ai.models.map {
                    ["id": $0.id, "label": $0.label, "note": $0.note, "thinkingLevels": $0.thinkingLevels]
                },
                "url": ai.url,
                "keyUrl": ai.keyUrl,
            ]
        }
        let status: [String: Any] = [
            "t": "status",
            "act": g.act,
            "see": g.see,
            "agent": g.agent ?? NSNull(),
            "ais": ais,
            "looked": g.looked,
            "ready": g.ready,
            "login": login,
            "spend": g.spend,
        ]
        guard let data = try? JSONSerialization.data(withJSONObject: status), let json = String(data: data, encoding: .utf8) else { return }
        web.evaluateJavaScript("window.welcome && welcome(\(json))", completionHandler: nil)
    }

    func open(_ pane: String) {
        if let url = URL(string: "x-apple.systempreferences:com.apple.preference.security?\(pane)") {
            NSWorkspace.shared.open(url)
        }
    }

    func userContentController(_ ucc: WKUserContentController, didReceive message: WKScriptMessage) {
        guard let body = message.body as? [String: Any], let t = body["t"] as? String else { return }
        switch t {
        case "ready":
            report()
        case "check":
            app.check(force: true)
        case "act":
            // macOS shows its own prompt the first time, then Settings has the switch.
            let options = [kAXTrustedCheckOptionPrompt.takeUnretainedValue() as String: true] as CFDictionary
            if !AXIsProcessTrustedWithOptions(options) { open("Privacy_Accessibility") }
        case "see":
            if !CGRequestScreenCaptureAccess() { open("Privacy_ScreenCapture") }
        case "use":
            // The person picked the AI their tasks run on.
            if let id = body["id"] as? String { app.use(id) }
        case "get":
            if let id = body["id"] as? String { app.get(id) }
        case "model":
            if let id = body["id"] as? String, let model = body["model"] as? String {
                app.setProviderModel(id: id, model: model)
            }
        case "thinking":
            if let id = body["id"] as? String, let level = body["thinking"] as? String {
                app.setProviderThinking(id: id, level: level)
            }
        case "setKey":
            if let id = body["id"] as? String, let key = body["key"] as? String {
                app.saveKey(id: id, key: key)
            } else if let id = body["id"] as? String {
                app.promptForKey(id: id)
            }
        case "clearKey":
            if let id = body["id"] as? String {
                app.clearKey(id: id)
            }
        case "keyUrl":
            if let id = body["id"] as? String {
                app.openKeyUrl(id)
            }
        case "reset":
            // macOS keeps one entry per app, tied to the signature it had when
            // it was allowed. After a rebuild the switch can show on and still
            // not count. Clear Waldo's own entries, nobody else's, and ask again.
            for service in ["Accessibility", "ScreenCapture", "PostEvent"] {
                let p = Process()
                p.executableURL = URL(fileURLWithPath: "/usr/bin/tccutil")
                p.arguments = ["reset", service, Bundle.main.bundleIdentifier ?? "com.justusewaldo.waldo"]
                p.standardOutput = FileHandle.nullDevice
                p.standardError = FileHandle.nullDevice
                try? p.run()
                p.waitUntilExit()
            }
            let options = [kAXTrustedCheckOptionPrompt.takeUnretainedValue() as String: true] as CFDictionary
            _ = AXIsProcessTrustedWithOptions(options)
            _ = CGRequestScreenCaptureAccess()
            open("Privacy_Accessibility")
            app.check(force: true)
        case "login":
            app.toggleLogin()
            report()
        case "ask":
            window.close()
            onAsk()
        default:
            break
        }
    }
}

// MARK: - The app

final class WaldoApp: NSObject, NSApplicationDelegate, NSMenuDelegate {
    var item: NSStatusItem!
    var task: Process?
    /// `waldo serve`: MCP servers for other AI apps, under this app's grants.
    var body: Process?
    var welcome: Welcome?
    var hotKey: EventHotKeyRef?
    var path = "/usr/bin:/bin"
    /// What Waldo had at the last check.
    var grants = Grants()
    var lastCheck = Date.distantPast
    var checking = false
    /// The person has seen the setup this session, so finishing it gets a word.
    var settingUp = false
    let setupItem = NSMenuItem(title: "Finish Setting Up Waldo…", action: #selector(showWelcome), keyEquivalent: "")
    /// The menu bar glove, and the same glove with an orange dot for "finish setting up".
    var glove: NSImage?
    /// A status bar button tints only template images, and only one way, so
    /// these are drawn: the glove in the menu bar's own text colour, and a badge.
    func badged(_ badge: @escaping (NSRect) -> Void) -> NSImage? {
        glove.map { g in
            NSImage(size: NSSize(width: 23, height: 18), flipped: false) { _ in
                let box = NSRect(x: 0, y: 0, width: 18, height: 18)
                g.draw(in: box, from: .zero, operation: .sourceOver, fraction: 1)
                NSColor.labelColor.set()
                box.fill(using: .sourceAtop)
                badge(NSRect(x: 14.5, y: 9.5, width: 8.5, height: 8.5))
                return true
            }
        }
    }
    /// Setup to finish: an orange dot.
    lazy var gloveWithDot = badged { r in
        NSColor.systemOrange.setFill()
        NSBezierPath(ovalIn: r).fill()
    }
    /// Paused: an orange pause sign.
    lazy var glovePaused = badged { r in
        NSColor.systemOrange.setFill()
        NSBezierPath(ovalIn: r).fill()
        NSColor.white.setFill()
        NSBezierPath(rect: NSRect(x: r.minX + 2.4, y: r.minY + 2, width: 1.4, height: 4.5)).fill()
        NSBezierPath(rect: NSRect(x: r.minX + 4.7, y: r.minY + 2, width: 1.4, height: 4.5)).fill()
    }
    /// Stopped: a red dot.
    lazy var gloveStopped = badged { r in
        NSColor.systemRed.setFill()
        NSBezierPath(ovalIn: r).fill()
    }
    /// Bypass permissions on: an orange bolt badge.
    lazy var gloveBypassed = badged { r in
        NSColor.systemOrange.setFill()
        NSBezierPath(ovalIn: r).fill()
        NSColor.white.setFill()
        let bolt = NSBezierPath()
        bolt.move(to: NSPoint(x: r.minX + 4.9, y: r.maxY - 1.3))
        bolt.line(to: NSPoint(x: r.minX + 2.3, y: r.midY - 0.2))
        bolt.line(to: NSPoint(x: r.minX + 4.2, y: r.midY - 0.2))
        bolt.line(to: NSPoint(x: r.minX + 3.6, y: r.minY + 1.3))
        bolt.line(to: NSPoint(x: r.minX + 6.2, y: r.midY + 0.2))
        bolt.line(to: NSPoint(x: r.minX + 4.3, y: r.midY + 0.2))
        bolt.close()
        bolt.fill()
    }
    let setupLine = NSMenuItem.separator()
    let working = NSMenuItem(title: "", action: nil, keyEquivalent: "")
    let pauseItem = NSMenuItem(title: "Pause Waldo", action: #selector(pauseOrPlay), keyEquivalent: "")
    /// Ends the task now, from a pause or while he works.
    let stopItem = NSMenuItem(title: "Stop Waldo", action: #selector(stopTask), keyEquivalent: "")
    let bypassItem = NSMenuItem(title: "Bypass Permissions", action: #selector(toggleBypass), keyEquivalent: "")
    /// A note for the AI while it works. Shows while a task runs or waits on a pause.
    let steerItem = NSMenuItem(title: "Steer Waldo…", action: #selector(steerFromMenu), keyEquivalent: "")
    /// Settings: the two stop zones.
    let settingsItem = NSMenuItem(title: "Settings", action: nil, keyEquivalent: "")
    let cornerItem = NSMenuItem(title: "Stop at Top-Left Corner", action: #selector(toggleCorner), keyEquivalent: "")
    let edgeItem = NSMenuItem(title: "Stop at Right Edge", action: #selector(toggleEdge), keyEquivalent: "")
    /// Off by default. On, every run is recorded in full: model calls, tool
    /// calls, screenshots, and what the person did.
    let tracesItem = NSMenuItem(title: "Keep Screenshots and Full Run Records", action: #selector(toggleTraces), keyEquivalent: "")
    /// Saved workflows, one click each.
    let workflowsItem = NSMenuItem(title: "Workflows", action: nil, keyEquivalent: "")
    /// The switches as last seen, so the menu bar glove shows them.
    var isPaused = false
    var isStopped = false
    var isBypassed = false
    /// What the person's own Gemini key has cost this month, by Waldo's own count.
    let spendItem = NSMenuItem(title: "Your Gemini Key", action: #selector(showSpend), keyEquivalent: "")
    let loginItem = NSMenuItem(title: "Open at Login", action: #selector(toggleLoginItem), keyEquivalent: "")
    /// The AI tasks run on: Claude, Gemini, or ChatGPT, each on its own plan.
    let runsOn = NSMenuItem(title: "Runs On", action: nil, keyEquivalent: "")

    func applicationDidFinishLaunching(_ n: Notification) {
        path = loginPath()
        try? FileManager.default.createDirectory(at: logDir, withIntermediateDirectories: true)
        item = NSStatusBar.system.statusItem(withLength: NSStatusItem.variableLength)
        if let icon = NSImage(named: "MenuIcon") {
            icon.isTemplate = true
            icon.size = NSSize(width: 18, height: 18)
            glove = icon
            item.button?.image = icon
        } else {
            item.button?.title = "Waldo"
        }
        item.button?.toolTip = "Waldo"
        item.menu = menu()
        listen()
        serve()
        watchGrants()
        grants = readGrants(path: path, cachedOnly: true)
        record(grants)
        isPaused = paused()
        isStopped = stopped()
        isBypassed = bypassNow()
        showGrants()
        // Refresh full runtime discovery asynchronously right after launch.
        check(force: true)
        // Opening the app brings up the box. `--no-box` starts it quietly,
        // as after an update while the person is busy.
        if !grants.ready {
            showWelcome()
        } else if !CommandLine.arguments.contains("--no-box") {
            ask()
        }
    }

    // MARK: The listener: what macOS has granted, checked all along

    /// Checks often while anything is missing, and now and then once all is
    /// there, so a grant taken away later shows too. Coming back to the
    /// app, and macOS saying the Accessibility list changed, check at once.
    func watchGrants() {
        Timer.scheduledTimer(withTimeInterval: 1.5, repeats: true) { _ in
            app.check()
            app.watchSwitches()
        }
        NotificationCenter.default.addObserver(forName: NSApplication.didBecomeActiveNotification, object: nil, queue: .main) { _ in
            app.check(force: true)
        }
        DistributedNotificationCenter.default().addObserver(forName: .init("com.apple.accessibility.api"), object: nil, queue: .main) { _ in
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.5) { app.check(force: true) }
        }
    }

    func check(force: Bool = false) {
        if checking { return }
        let due = grants.ready ? 20.0 : 1.5
        if !force && Date().timeIntervalSince(lastCheck) < due - 0.1 { return }
        checking = true
        let path = self.path
        DispatchQueue.global(qos: .utility).async {
            let g = readGrants(path: path)
            DispatchQueue.main.async {
                app.checking = false
                app.lastCheck = Date()
                let was = app.grants
                app.grants = g
                if g != was {
                    record(g)
                    app.showGrants()
                    if g.ready && !was.ready && app.settingUp { app.showWelcome() }
                }
                if app.welcome?.visible == true { app.welcome?.report() }
            }
        }
    }

    /// The pause, stop, and bypass switches. The person can throw them in the
    /// overlay, with esc, in a terminal, or here, so the glove follows them.
    func watchSwitches() {
        let p = paused(), h = stopped(), b = bypassNow()
        if p != isPaused || h != isStopped || b != isBypassed {
            isPaused = p
            isStopped = h
            isBypassed = b
            showGrants()
        }
    }

    /// The reminder: while anything is missing, the glove in the menu bar
    /// wears an orange dot and the menu leads with the way to finish. Paused,
    /// it wears a pause sign. Stopped, a red dot. Bypass on, an orange bolt.
    func showGrants() {
        let icon = !grants.ready ? gloveWithDot : isStopped ? gloveStopped : isPaused ? glovePaused : isBypassed ? gloveBypassed : glove
        item.button?.image = icon ?? glove
        item.button?.toolTip = !grants.ready
            ? "Waldo needs a few things from you. Click to finish setting up."
            : isBypassed ? "Waldo (Bypass permissions on)" : "Waldo"
        setupItem.isHidden = grants.ready
        setupLine.isHidden = grants.ready
    }

    /// Opening the app again, from the Dock, Finder, or Spotlight, brings up the box.
    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
        ask()
        return false
    }

    func menu() -> NSMenu {
        let m = NSMenu()
        m.delegate = self
        m.addItem(setupItem)
        m.addItem(setupLine)
        let askItem = NSMenuItem(title: "Ask Waldo…", action: #selector(askFromMenu), keyEquivalent: "w")
        askItem.keyEquivalentModifierMask = [.control, .option]
        m.addItem(askItem)
        m.addItem(.separator())
        working.isEnabled = false
        m.addItem(working)
        m.addItem(pauseItem)
        m.addItem(steerItem)
        m.addItem(stopItem)
        m.addItem(.separator())
        m.addItem(NSMenuItem(title: "History and Workflows…", action: #selector(showLibrary), keyEquivalent: ""))
        workflowsItem.submenu = NSMenu()
        m.addItem(workflowsItem)
        m.addItem(.separator())
        spendItem.toolTip = "What Waldo has used on your own key, by his own count, and the limit he stops at. waldo budget changes it. A click opens Google's page, which has the real bill."
        m.addItem(spendItem)
        // Everything set once and left alone lives in Settings.
        let settings = NSMenu()
        runsOn.submenu = NSMenu()
        settings.addItem(runsOn)
        settings.addItem(NSMenuItem(title: "Permissions…", action: #selector(showWelcome), keyEquivalent: ""))
        settings.addItem(loginItem)
        let connect = NSMenu()
        for (title, id) in [("Claude Code", "claude"), ("Antigravity", "agy"), ("Cursor", "cursor")] {
            let i = NSMenuItem(title: title, action: #selector(connectApp(_:)), keyEquivalent: "")
            i.representedObject = id
            i.target = self
            connect.addItem(i)
        }
        let other = NSMenuItem(title: "Copy Setup for Another App", action: #selector(connectApp(_:)), keyEquivalent: "")
        other.target = self
        connect.addItem(other)
        let connectItem = NSMenuItem(title: "Connect an AI App", action: nil, keyEquivalent: "")
        connectItem.submenu = connect
        settings.addItem(connectItem)
        settings.addItem(.separator())
        let zonesHead = NSMenuItem(title: "Stop Zones", action: nil, keyEquivalent: "")
        zonesHead.isEnabled = false
        settings.addItem(zonesHead)
        cornerItem.target = self
        cornerItem.toolTip = "Push the pointer into the top-left corner to stop Waldo."
        settings.addItem(cornerItem)
        edgeItem.target = self
        edgeItem.toolTip = "Push the pointer into the right edge to stop Waldo."
        settings.addItem(edgeItem)
        let always = NSMenuItem(title: "Esc, Pause, and Stop always work.", action: nil, keyEquivalent: "")
        always.isEnabled = false
        settings.addItem(always)
        settings.addItem(.separator())
        tracesItem.target = self
        tracesItem.toolTip = "Keep every model call, tool call, and screenshot of each run in its folder in ~/.waldo. With this off, a run keeps its task, steps, answer, and usage."
        settings.addItem(tracesItem)
        settings.addItem(NSMenuItem(title: "Save Last Transcript", action: #selector(saveTranscript), keyEquivalent: ""))
        settings.addItem(NSMenuItem(title: "Show Activity Log", action: #selector(showLog), keyEquivalent: ""))
        settings.addItem(NSMenuItem(title: "Open Waldo Folder", action: #selector(openWaldoFolder), keyEquivalent: ""))
        for i in settings.items where i.action != nil && i.target == nil { i.target = self }
        settingsItem.submenu = settings
        m.addItem(settingsItem)
        m.addItem(bypassItem)
        m.addItem(.separator())
        m.addItem(NSMenuItem(title: "About Waldo", action: #selector(about), keyEquivalent: ""))
        m.addItem(NSMenuItem(title: "Quit Waldo", action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q"))
        for i in m.items where i.action != nil && i.target == nil && i.action != #selector(NSApplication.terminate(_:)) { i.target = self }
        return m
    }

    func menuWillOpen(_ menu: NSMenu) {
        let now = currentTask()
        let running = now?.state == "running"
        let b = bypassed()
        let suffix = bypassNow() ? " (bypass on)" : ""
        working.title = !grants.ready ? "Waldo needs setting up"
            : stopped() ? "Waldo is stopped"
            : paused() ? "Waldo is paused"
            : running && now?.driver != nil ? "\(now?.driver ?? "") is driving Waldo\(suffix)"
            : running ? "Waldo is working on a task\(suffix)"
            : now != nil ? "Waldo's box is open\(suffix)" : "Waldo is ready\(suffix)"
        pauseItem.title = stopped() || paused() ? "Play" : "Pause Waldo"
        stopItem.isHidden = !(running || paused())
        steerItem.isHidden = !(running || paused()) || stopped()
        cornerItem.state = cornerStopOn() ? .on : .off
        edgeItem.state = edgeStopOn() ? .on : .off
        tracesItem.state = tracesOn() ? .on : .off
        fillWorkflows()
        // The month so far, fresh each time the menu opens.
        let s = spendNow()
        spendItem.title = "Your Gemini key: \(s ?? grants.spend)"
        // It is about a key the person added, so it shows only with one.
        let googleKey = grants.ais.contains { $0.id == "gemini" && $0.hasKey }
        spendItem.isHidden = !googleKey || (s ?? grants.spend).isEmpty
        bypassItem.state = b ? .on : .off
        bypassItem.toolTip = "Skip hard-stop confirmation dialogs for money, sending, passwords, and destructive actions."
        loginItem.state = SMAppService.mainApp.status == .enabled ? .on : .off
        fillRunsOn()
    }

    func thinkingMenuLabel(_ level: String) -> String {
        switch level.lowercased() {
        case "off": return "Off (Fastest)"
        case "low": return "Low"
        case "medium": return "Medium"
        case "high": return "High"
        case "xhigh": return "Extra (Deepest)"
        default: return level.capitalized
        }
    }

    /// One line per AI: a tick on the one tasks run on, plus per-provider model, thinking, and API key controls.
    func fillRunsOn() {
        let sub = runsOn.submenu ?? NSMenu()
        sub.removeAllItems()
        let activeAI = grants.ais.first(where: { $0.id == grants.agent }) ?? grants.ais.first
        for ai in grants.ais {
            let thinkSuffix = (!ai.thinkingLevels.isEmpty && ai.thinking != "off") ? " · Thinking \(ai.thinkingLabel)" : ""
            let modeLabel = ai.hasKey
                ? "API key · \(ai.modelLabel)\(thinkSuffix)"
                : ai.found
                    ? "\(ai.name) · \(ai.modelLabel)\(thinkSuffix)"
                    : ai.hasCli
                    ? "\(ai.name) · Not Ready…"
                    : (ai.id == "opencode" ? "Install OpenCode…" : "Set Key or Get CLI…")
            let title = "\(ai.brand) (\(modeLabel))"
            let item = NSMenuItem(title: title, action: #selector(pickAI(_:)), keyEquivalent: "")
            item.representedObject = ai.id
            item.state = ai.id == grants.agent ? .on : .off
            item.toolTip = ai.found
                ? "Tasks run on \(ai.name) (\(ai.model), via \(ai.interface))."
                : ai.hasCli ? ai.readyError ?? "\(ai.name) is not ready."
                : "Configure an API key or install \(ai.name)."
            item.target = self
            sub.addItem(item)
        }
        if grants.ais.isEmpty {
            let none = NSMenuItem(title: "Checking…", action: nil, keyEquivalent: "")
            none.isEnabled = false
            sub.addItem(none)
        } else if let current = activeAI {
            sub.addItem(.separator())
            let modelHeader = NSMenuItem(title: "\(current.brand) Model", action: nil, keyEquivalent: "")
            modelHeader.isEnabled = false
            sub.addItem(modelHeader)
            let primaryModels = Array(current.models.prefix(12))
            let overflowModels = Array(current.models.dropFirst(12))
            for m in primaryModels {
                let title = m.note.isEmpty ? m.label : "\(m.label) · \(m.note)"
                let mItem = NSMenuItem(title: title, action: #selector(pickModel(_:)), keyEquivalent: "")
                mItem.representedObject = [current.id, m.id]
                mItem.state = current.model.lowercased() == m.id.lowercased() ? .on : .off
                mItem.target = self
                sub.addItem(mItem)
            }
            if !overflowModels.isEmpty {
                let moreSub = NSMenu()
                for m in overflowModels {
                    let title = m.note.isEmpty ? m.label : "\(m.label) · \(m.note)"
                    let mItem = NSMenuItem(title: title, action: #selector(pickModel(_:)), keyEquivalent: "")
                    mItem.representedObject = [current.id, m.id]
                    mItem.state = current.model.lowercased() == m.id.lowercased() ? .on : .off
                    mItem.target = self
                    moreSub.addItem(mItem)
                }
                let moreItem = NSMenuItem(title: "More \(current.brand) Models (\(overflowModels.count))", action: nil, keyEquivalent: "")
                moreItem.submenu = moreSub
                sub.addItem(moreItem)
            }
            let customModelItem = NSMenuItem(title: "Custom \(current.brand) Model…", action: #selector(pickCustomModel(_:)), keyEquivalent: "")
            customModelItem.representedObject = current.id
            customModelItem.target = self
            sub.addItem(customModelItem)

            if !current.thinkingLevels.isEmpty {
                sub.addItem(.separator())
                let thinkHeader = NSMenuItem(title: "\(current.brand) Thinking", action: nil, keyEquivalent: "")
                thinkHeader.isEnabled = false
                sub.addItem(thinkHeader)
                for level in current.thinkingLevels {
                    let tItem = NSMenuItem(title: thinkingMenuLabel(level), action: #selector(pickThinking(_:)), keyEquivalent: "")
                    tItem.representedObject = [current.id, level]
                    tItem.state = current.thinking.lowercased() == level.lowercased() ? .on : .off
                    tItem.target = self
                    sub.addItem(tItem)
                }
            }

            sub.addItem(.separator())
            let keySub = NSMenu()
            for ai in grants.ais where ai.id != "opencode" && !ai.keyUrl.isEmpty {
                let kTitle = ai.hasKey ? "\(ai.brand) API Key (Configured)…" : "Set \(ai.brand) API Key…"
                let kItem = NSMenuItem(title: kTitle, action: #selector(pickKey(_:)), keyEquivalent: "")
                kItem.representedObject = ai.id
                kItem.state = ai.hasKey ? .on : .off
                kItem.target = self
                keySub.addItem(kItem)
            }
            let keyMenu = NSMenuItem(title: "Bring Your Own API Key", action: nil, keyEquivalent: "")
            keyMenu.submenu = keySub
            sub.addItem(keyMenu)

            let refreshItem = NSMenuItem(title: "Refresh Models & Harnesses", action: #selector(refreshDiscovery), keyEquivalent: "")
            refreshItem.target = self
            sub.addItem(refreshItem)
        }
        runsOn.title = activeAI.map {
            let thinkSuffix = ($0.thinkingLevels.isEmpty || $0.thinking == "off") ? "" : " · \($0.thinkingLabel)"
            return "Runs On \($0.brand) (\($0.modelLabel)\(thinkSuffix))"
        } ?? "Runs On"
    }

    /// One line per saved workflow. A click runs it in Waldo's box.
    func fillWorkflows() {
        let sub = workflowsItem.submenu ?? NSMenu()
        sub.removeAllItems()
        let list = savedWorkflows()
        if list.isEmpty {
            let none = NSMenuItem(title: "No saved workflows yet", action: nil, keyEquivalent: "")
            none.isEnabled = false
            sub.addItem(none)
            let how = NSMenuItem(title: "Save one from Waldo's box with ⌘S", action: nil, keyEquivalent: "")
            how.isEnabled = false
            sub.addItem(how)
        }
        for w in list {
            let item = NSMenuItem(title: w.name, action: #selector(runWorkflow(_:)), keyEquivalent: "")
            item.representedObject = w.task
            item.toolTip = w.task
            item.target = self
            sub.addItem(item)
        }
        sub.addItem(.separator())
        let manage = NSMenuItem(title: "Manage Workflows…", action: #selector(showLibrary), keyEquivalent: "")
        manage.target = self
        sub.addItem(manage)
    }

    @objc func runWorkflow(_ sender: NSMenuItem) {
        guard let task = sender.representedObject as? String else { return }
        ask(["--box", task])
    }

    @objc func showLibrary() { ask(["--library"]) }

    /// This month's total from the file the waldo command keeps, or nil.
    func spendNow() -> String? {
        guard let data = try? Data(contentsOf: state.appendingPathComponent("spend.json")),
              let v = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any],
              let usd = (v["usd"] as? NSNumber)?.doubleValue,
              let limit = (v["month_limit"] as? NSNumber)?.doubleValue else { return nil }
        let f = DateFormatter()
        f.locale = Locale(identifier: "en_US_POSIX")
        f.timeZone = TimeZone(identifier: "UTC")
        f.dateFormat = "yyyy-MM"
        let now = (v["month"] as? String) == f.string(from: Date()) ? usd : 0
        return String(format: "US$%.2f of US$%.0f this month", now, limit)
    }

    /// Google's own page for the person's account, where the real bill is.
    @objc func showSpend() {
        if let url = URL(string: "https://aistudio.google.com/spend") { NSWorkspace.shared.open(url) }
    }

    @objc func saveTranscript() {
        let (code, out) = waldoOutput(["transcript", "last"])
        let path = out.split(separator: "\n").last.map(String.init) ?? ""
        if code == 0, FileManager.default.fileExists(atPath: path) {
            NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: path)])
        } else {
            NSApp.activate(ignoringOtherApps: true)
            let alert = NSAlert()
            alert.messageText = "No transcript yet"
            alert.informativeText = "Waldo saves a transcript once he has run a task. Ask him for one, then try again."
            alert.runModal()
        }
    }

    /// A note for the AI mid task. Its next step reads it, and a pause ends.
    @objc func steerFromMenu() {
        NSApp.activate(ignoringOtherApps: true)
        let alert = NSAlert()
        alert.messageText = "Steer Waldo"
        alert.informativeText = "Tell the AI what to do differently. It reads your note with its next step."
        let input = NSTextField(frame: NSRect(x: 0, y: 0, width: 340, height: 24))
        input.placeholderString = "Use the blue folder, not the green one"
        alert.accessoryView = input
        alert.addButton(withTitle: "Send")
        alert.addButton(withTitle: "Cancel")
        alert.window.initialFirstResponder = input
        if alert.runModal() == .alertFirstButtonReturn {
            let text = input.stringValue.trimmingCharacters(in: .whitespacesAndNewlines)
            if !text.isEmpty { waldo(["steer", text]) }
        }
        watchSwitches()
    }

    @objc func toggleCorner() {
        waldo(["corner", cornerStopOn() ? "off" : "on"])
    }

    @objc func toggleEdge() {
        waldo(["edge", edgeStopOn() ? "off" : "on"])
    }

    @objc func toggleTraces() {
        waldo(["traces", tracesOn() ? "off" : "on"])
    }

    /// ~/.waldo: every session, run, trace, transcript, and workflow, one folder each.
    @objc func openWaldoFolder() {
        let (code, out) = waldoOutput(["traces", "path"])
        let path = code == 0 && !out.isEmpty ? out : dataDir.path
        try? FileManager.default.createDirectory(atPath: path, withIntermediateDirectories: true)
        NSWorkspace.shared.open(URL(fileURLWithPath: path))
    }

    @objc func refreshDiscovery() {
        let path = self.path
        DispatchQueue.global(qos: .utility).async {
            _ = waldo(["discover", "--refresh"], path: path, timeout: 30.0)
            DispatchQueue.main.async {
                app.check(force: true)
            }
        }
    }

    @objc func pickAI(_ sender: NSMenuItem) {
        guard let id = sender.representedObject as? String else { return }
        if grants.ais.first(where: { $0.id == id })?.found == true {
            use(id)
        } else if let ai = grants.ais.first(where: { $0.id == id }), ai.hasCli, let why = ai.readyError {
            // Installed, and signed out: a key is not what is missing.
            NSApp.activate(ignoringOtherApps: true)
            let alert = NSAlert()
            alert.messageText = "\(ai.name) is not ready"
            alert.informativeText = why
            alert.runModal()
            check(force: true)
        } else if id == "opencode" {
            get(id)
        } else {
            promptForKey(id: id)
        }
    }

    @objc func pickModel(_ sender: NSMenuItem) {
        guard let pair = sender.representedObject as? [String], pair.count == 2 else { return }
        setProviderModel(id: pair[0], model: pair[1])
    }

    @objc func pickCustomModel(_ sender: NSMenuItem) {
        guard let id = sender.representedObject as? String else { return }
        let ai = grants.ais.first(where: { $0.id == id })
        let brand = ai?.brand ?? id.capitalized
        NSApp.activate(ignoringOtherApps: true)
        let alert = NSAlert()
        alert.messageText = "Custom \(brand) Model"
        alert.informativeText = "Enter a model ID for \(brand) (or leave blank to reset to \(brand)'s default model)."
        let input = NSTextField(frame: NSRect(x: 0, y: 0, width: 320, height: 24))
        input.stringValue = ai?.model ?? ""
        input.placeholderString = "e.g. \(ai?.model ?? "model-id")"
        alert.accessoryView = input
        alert.addButton(withTitle: "Save Model")
        alert.addButton(withTitle: "Reset to Default")
        alert.addButton(withTitle: "Cancel")
        alert.window.initialFirstResponder = input
        let resp = alert.runModal()
        if resp == .alertFirstButtonReturn {
            let val = input.stringValue.trimmingCharacters(in: .whitespacesAndNewlines)
            setProviderModel(id: id, model: val.isEmpty ? "reset" : val)
        } else if resp == .alertSecondButtonReturn {
            setProviderModel(id: id, model: "reset")
        }
    }

    @objc func pickThinking(_ sender: NSMenuItem) {
        guard let pair = sender.representedObject as? [String], pair.count == 2 else { return }
        setProviderThinking(id: pair[0], level: pair[1])
    }

    @objc func pickKey(_ sender: NSMenuItem) {
        guard let id = sender.representedObject as? String else { return }
        promptForKey(id: id)
    }

    /// Picks the AI every task after this one runs on.
    func use(_ id: String) {
        waldo(["use", id])
        check(force: true)
    }

    func setProviderModel(id: String, model: String) {
        waldo(["model", id, model])
        check(force: true)
    }

    func setProviderThinking(id: String, level: String) {
        waldo(["thinking", id, level])
        check(force: true)
    }

    func saveKey(id: String, key: String) {
        let trimmed = key.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return }
        let (code, said) = waldoOutput(["key", id, "-"], input: trimmed)
        guard code == 0 else {
            NSApp.activate(ignoringOtherApps: true)
            let alert = NSAlert()
            alert.messageText = "The key was not saved"
            alert.informativeText = said
            alert.runModal()
            return
        }
        waldo(["use", id])
        check(force: true)
    }

    func clearKey(id: String) {
        waldo(["key", id, "--clear"])
        check(force: true)
    }

    func openKeyUrl(_ id: String) {
        if let ai = grants.ais.first(where: { $0.id == id }), let url = URL(string: ai.keyUrl) {
            NSWorkspace.shared.open(url)
        }
    }

    func promptForKey(id: String) {
        let ai = grants.ais.first(where: { $0.id == id })
        let brand = ai?.brand ?? id.capitalized
        NSApp.activate(ignoringOtherApps: true)
        let alert = NSAlert()
        alert.messageText = "Use Your Own \(brand) API Key"
        alert.informativeText = "This is optional. Waldo runs on the login you already have in Claude Code or Antigravity. With a key, tasks on \(brand) are billed to that key's account. It stays on this Mac, in a file only you can read. Waldo sends it to \(id == "gemini" ? "Google" : id == "claude" ? "Anthropic" : id == "codex" ? "OpenAI" : id == "grok" ? "xAI" : brand) and nowhere else."
        let input = NSSecureTextField(frame: NSRect(x: 0, y: 0, width: 340, height: 24))
        input.placeholderString = "Paste \(brand) API key…"
        alert.accessoryView = input
        alert.addButton(withTitle: "Save & Use Key")
        alert.addButton(withTitle: "Get API Key…")
        if ai?.hasKey == true {
            alert.addButton(withTitle: "Remove Saved Key")
        }
        alert.addButton(withTitle: "Cancel")
        alert.window.initialFirstResponder = input
        let resp = alert.runModal()
        if resp == .alertFirstButtonReturn {
            saveKey(id: id, key: input.stringValue)
        } else if resp == .alertSecondButtonReturn {
            openKeyUrl(id)
        } else if ai?.hasKey == true && resp == .alertThirdButtonReturn {
            clearKey(id: id)
        }
    }

    /// Opens the page to get an AI that is not installed yet. The listener
    /// notices it once it is.
    func get(_ id: String) {
        if let ai = grants.ais.first(where: { $0.id == id }), let url = URL(string: ai.url) {
            NSWorkspace.shared.open(url)
        }
        check(force: true)
    }

    /// Serves other AI apps: each one's MCP server runs as a child of this
    /// app, so it uses this app's grants. It ends when the app does.
    func serve() {
        let p = Process()
        p.executableURL = URL(fileURLWithPath: waldoPath)
        p.arguments = ["serve"]
        p.environment = sanitizedEnv(path: path)
        p.currentDirectoryURL = home
        p.standardInput = FileHandle.nullDevice
        p.standardOutput = FileHandle.nullDevice
        p.standardError = FileHandle.nullDevice
        if (try? p.run()) != nil { body = p }
    }

    /// Adds Waldo to another AI app's MCP settings, and says how it went.
    @objc func connectApp(_ sender: NSMenuItem) {
        let (_, out) = waldoOutput(["connect"] + ((sender.representedObject as? String).map { [$0] } ?? []), timeout: 30)
        if sender.representedObject == nil {
            NSPasteboard.general.clearContents()
            NSPasteboard.general.setString(out, forType: .string)
        }
        NSApp.activate(ignoringOtherApps: true)
        let alert = NSAlert()
        alert.messageText = sender.representedObject == nil ? "Copied" : "Connect Waldo"
        alert.informativeText = sender.representedObject == nil ? "Paste it into your AI app's MCP settings." : out
        alert.runModal()
    }

    // control-option-W anywhere
    func listen() {
        var spec = EventTypeSpec(eventClass: OSType(kEventClassKeyboard), eventKind: UInt32(kEventHotKeyPressed))
        InstallEventHandler(GetApplicationEventTarget(), { _, _, _ in
            DispatchQueue.main.async { app.ask() }
            return noErr
        }, 1, &spec, nil, nil)
        let id = EventHotKeyID(signature: OSType(0x5741_4C44), id: 1)
        RegisterEventHotKey(UInt32(kVK_ANSI_W), UInt32(controlKey | optionKey), id, GetApplicationEventTarget(), 0, &hotKey)
    }

    @objc func askFromMenu() { ask() }

    /// Brings up Waldo's box. The waldo command runs the rest: the task on
    /// the AI picked, Waldo on screen, the answer, and any follow-up.
    /// `extra` goes to `waldo do`: a workflow to run, or the library to show.
    func ask(_ extra: [String] = []) {
        // One task at a time. If its box is open, bring that forward.
        if let now = currentTask() {
            if let box = now.box, alive(box) { kill(box, SIGUSR1) }
            return
        }
        if task?.isRunning == true { return }
        // A grant may have just come in: ask macOS in a fresh child process
        // using `--cached` so opening the box never blocks on ACP probes.
        grants = readGrants(path: path, cachedOnly: true)
        showGrants()
        if Date().timeIntervalSince(lastCheck) > 60 {
            check()
        }
        guard grants.ready else { return showWelcome() }
        // Stopped or paused from before: a task typed into the box starts him again.
        let p = Process()
        p.executableURL = URL(fileURLWithPath: waldoPath)
        p.arguments = ["do"] + extra
        p.environment = sanitizedEnv(path: path)
        p.currentDirectoryURL = home
        let log = logDir.appendingPathComponent("tasks.log")
        if !FileManager.default.fileExists(atPath: log.path) { FileManager.default.createFile(atPath: log.path, contents: nil) }
        try? FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: log.path)
        if let handle = try? FileHandle(forWritingTo: log) {
            handle.seekToEndOfFile()
            p.standardOutput = handle
            p.standardError = handle
        }
        p.terminationHandler = { _ in DispatchQueue.main.async { app.task = nil } }
        do {
            try p.run()
            task = p
        } catch {
            NSLog("Waldo could not start a task: \(error)")
        }
    }

    /// Stop ends the task at once: the agent and all it started, and Waldo
    /// on screen. From a pause it is one click.
    @objc func stopTask() {
        waldo(["stop", "stopped from the menu bar"])
        watchSwitches()
    }

    /// Quitting ends everything Waldo is doing, all at once: the task, the
    /// agent and all it started, Waldo on screen, and the box. Your mouse and
    /// keyboard are free, and nothing of his keeps running.
    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        let ended = endTask()
        body?.terminate()
        // A pause was for that task, which is gone.
        if ended { try? FileManager.default.removeItem(atPath: pauseFile) }
        return .terminateNow
    }

    /// Ends the task and everything under it: asks, waits up to a second,
    /// then insists. True if there was one.
    @discardableResult
    func endTask() -> Bool {
        var groups: [pid_t] = []
        var pids: [pid_t] = []
        if let now = currentTask(), now.driver != nil {
            // Another app's AI is driving. Its processes are its own: Waldo
            // stops, and every tool call it makes after this is refused.
            waldo(["stop", "Waldo.app quit"])
        } else if let now = currentTask() {
            if let g = now.group, g > 1 { groups.append(g) }
            // The session leads a group of its own, with its box in it.
            let pg = getpgid(now.pid)
            if pg > 1 && pg != getpgrp() { groups.append(pg) } else { pids.append(now.pid) }
            if let b = now.box, b > 1 { pids.append(b) }
        }
        if let p = task, p.isRunning { pids.append(p.processIdentifier) }
        if groups.isEmpty && pids.isEmpty { return false }
        for g in groups { killpg(g, SIGTERM) }
        for p in pids { kill(p, SIGTERM) }
        let anyLeft = { groups.contains { killpg($0, 0) == 0 } || pids.contains { alive($0) } }
        let deadline = Date().addingTimeInterval(1.0)
        while anyLeft() && Date() < deadline { usleep(25_000) }
        for g in groups where killpg(g, 0) == 0 { killpg(g, SIGKILL) }
        for p in pids where alive(p) { kill(p, SIGKILL) }
        try? FileManager.default.removeItem(at: state.appendingPathComponent("task.json"))
        task = nil
        return true
    }

    /// Pause holds Waldo where he is: his tool calls wait, and the task goes
    /// on after play. Play also clears a stop.
    @objc func pauseOrPlay() {
        if stopped() || paused() {
            waldo(["play"])
        } else {
            waldo(["pause", "paused from the menu bar"])
        }
        watchSwitches()
    }

    /// Turning bypass on needs a real click, by the same test as the gate
    /// panel's Allow: a click that software posts, or a press sent through the
    /// accessibility API, does nothing. Turning it off is always allowed.
    @objc func toggleBypass() {
        guard bypassed() || realClick(NSApp.currentEvent) else {
            NSApp.activate(ignoringOtherApps: true)
            let alert = NSAlert()
            alert.messageText = "Bypass stays off"
            alert.informativeText = "Turning it on takes a click from your own mouse or trackpad. You can also run waldo bypass on in a terminal."
            alert.runModal()
            return
        }
        waldo(["bypass", bypassed() ? "off" : "on"])
        watchSwitches()
    }

    @objc func showWelcome() {
        if !grants.ready { settingUp = true }
        if welcome == nil { welcome = Welcome(onAsk: { [weak self] in self?.ask() }) }
        welcome?.show()
    }

    @objc func toggleLoginItem() { toggleLogin() }

    func toggleLogin() {
        do {
            if SMAppService.mainApp.status == .enabled {
                try SMAppService.mainApp.unregister()
            } else {
                try SMAppService.mainApp.register()
            }
        } catch {
            let alert = NSAlert()
            alert.messageText = "Waldo could not change Open at Login"
            alert.informativeText = "\(error.localizedDescription) You can add Waldo in System Settings, General, Login Items."
            NSApp.activate(ignoringOtherApps: true)
            alert.runModal()
        }
    }

    @objc func showLog() {
        let audit = state.appendingPathComponent("audit.jsonl")
        if FileManager.default.fileExists(atPath: audit.path) {
            NSWorkspace.shared.activateFileViewerSelecting([audit])
        } else {
            NSWorkspace.shared.open(state)
        }
    }

    @objc func about() {
        NSApp.activate(ignoringOtherApps: true)
        NSApp.orderFrontStandardAboutPanel(options: [
            .credits: NSAttributedString(string: "Hands for every AI on your Mac. Free for personal use. Business use needs a paid license for each machine: US$99 a year. Source available, by Veso AI. justusewaldo.com"),
        ])
    }
}

let application = NSApplication.shared
let app = WaldoApp()
application.delegate = app
application.setActivationPolicy(.accessory)
application.run()
