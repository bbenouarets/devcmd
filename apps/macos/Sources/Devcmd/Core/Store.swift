import AppKit
import SwiftUI

/// What the window shows: one page per area, opened as tabs.
enum Page: Hashable, Identifiable {
    case dashboard
    case device(String) // peer slug, or "local"
    case build
    case benchmarks
    case release
    case profile
    case devcontainer
    case handoff
    case docker
    case databases
    case ports
    case logs
    case vaults
    case mirrors
    case files
    case schedules
    case clean
    case sharing
    case security

    var id: String { "\(self)" }

    var symbol: String {
        switch self {
        case .dashboard: return "square.grid.2x2"
        case .device(let s): return s == "local" ? "laptopcomputer" : "desktopcomputer"
        case .build: return "hammer"
        case .benchmarks: return "speedometer"
        case .release: return "shippingbox"
        case .profile: return "flame"
        case .devcontainer: return "cube.transparent"
        case .handoff: return "arrow.left.arrow.right"
        case .docker: return "cube.box"
        case .databases: return "cylinder.split.1x2"
        case .ports: return "dot.radiowaves.left.and.right"
        case .logs: return "text.alignleft"
        case .vaults: return "books.vertical"
        case .mirrors: return "externaldrive.badge.timemachine"
        case .files: return "doc.on.clipboard"
        case .schedules: return "calendar.badge.clock"
        case .clean: return "sparkles"
        case .sharing: return "person.2.badge.key"
        case .security: return "lock.shield"
        }
    }

    var tint: Color {
        switch self {
        case .dashboard, .device: return Theme.blue
        case .build, .benchmarks, .release, .profile, .devcontainer, .handoff: return Theme.yellow
        case .docker, .databases, .ports, .logs: return Theme.cyan
        case .vaults, .mirrors, .files: return Theme.green
        case .schedules, .clean: return Theme.magenta
        case .sharing, .security: return Theme.red
        }
    }

    @MainActor func title(_ store: Store) -> String {
        switch self {
        case .dashboard: return "Dashboard"
        case .device(let s): return s == "local" ? (store.state?.device.name ?? "This device") : (store.peer(s)?.name ?? s)
        case .build: return "Build & Test"
        case .benchmarks: return "Benchmarks"
        case .release: return "Release"
        case .profile: return "Profiling"
        case .devcontainer: return "Dev Container"
        case .handoff: return "Handoff"
        case .docker: return "Docker"
        case .databases: return "Databases"
        case .ports: return "Ports"
        case .logs: return "Logs"
        case .vaults: return "Vaults"
        case .mirrors: return "Mirrors"
        case .files: return "Files & Clipboard"
        case .schedules: return "Schedules"
        case .clean: return "Cleanup"
        case .sharing: return "Sharing"
        case .security: return "Devices & Keys"
        }
    }

    var group: String {
        switch self {
        case .dashboard, .device: return "Devices"
        case .build, .benchmarks, .release, .profile, .devcontainer, .handoff: return "Project"
        case .docker, .databases, .ports, .logs: return "Services"
        case .vaults, .mirrors, .files: return "Sync"
        case .schedules, .clean: return "Automation"
        case .sharing, .security: return "Security"
        }
    }
}

@MainActor
final class Store: ObservableObject {
    @Published var state: AppState?
    @Published var overview: [Overview] = []
    @Published var loadError: String?
    @Published var loading = false

    @Published var tabs: [Page] = [.dashboard]
    @Published var page: Page = .dashboard

    @Published var sessions: [Session] = []
    @Published var activeSession: UUID?
    @Published var panelOpen = true
    /// Pages reload their own data when this changes (toolbar Refresh, ⇧⌘R).
    @Published var reloadToken = 0

    @Published var project: URL? {
        didSet {
            UserDefaults.standard.set(project?.path, forKey: "projectPath")
            Task { await loadProject() }
        }
    }
    @Published var projectInfo: ProjectInfo?
    @Published var notice: Notice?

    struct Notice: Identifiable {
        let id = UUID()
        let text: String
        let error: Bool
    }

    private var timer: Timer?

    init() {
        if let p = UserDefaults.standard.string(forKey: "projectPath"), FileManager.default.fileExists(atPath: p) {
            project = URL(fileURLWithPath: p)
        }
        Task { await refresh(); await loadProject() }
        timer = Timer.scheduledTimer(withTimeInterval: 15, repeats: true) { [weak self] _ in
            Task { @MainActor in
                guard let self, NSApp.isActive else { return }
                await self.refreshOverview()
            }
        }
    }

    // MARK: data

    var peers: [Peer] { state?.peers ?? [] }

    func peer(_ slug: String) -> Peer? { peers.first { $0.slug == slug || $0.id == slug } }

    func overview(for slug: String?) -> Overview? {
        overview.first { $0.slug == slug }
    }

    func online(_ slug: String) -> Bool {
        overview(for: slug)?.online ?? false
    }

    /// Devices that accept builds (for --on pickers).
    var buildDevices: [Overview] { overview.filter { !$0.isLocal && $0.acceptsBuilds && $0.online } }

    func refresh() async {
        loading = true
        defer { loading = false }
        do {
            state = try await CLI.query("state")
            loadError = nil
        } catch {
            loadError = error.localizedDescription
        }
        await refreshOverview()
    }

    func reloadAll() {
        reloadToken &+= 1
        Task { await refresh() }
    }

    func refreshOverview() async {
        if let o: [Overview] = try? await CLI.query("overview") { overview = o }
    }

    func loadProject() async {
        guard let project else { projectInfo = nil; return }
        projectInfo = try? await CLI.query("project", project.path)
    }

    // MARK: navigation

    func open(_ p: Page) {
        if !tabs.contains(p) { tabs.append(p) }
        page = p
    }

    func close(_ p: Page) {
        guard let i = tabs.firstIndex(of: p) else { return }
        tabs.remove(at: i)
        if tabs.isEmpty { tabs = [.dashboard] }
        if page == p { page = tabs[min(i, tabs.count - 1)] }
    }

    // MARK: commands

    var activeSessionObject: Session? {
        sessions.first { $0.id == activeSession } ?? sessions.last
    }

    /// The toolbar's destination (`--on`), shared with the Build page.
    var target: String { UserDefaults.standard.string(forKey: "build.on") ?? "" }

    /// ⌘B, ⌘U, ⌘R: build, test or run the project on the destination.
    func runProject(_ verb: String) {
        guard project != nil else { chooseProject(); return }
        var args = [verb]
        if !target.isEmpty { args += ["--on", target == "all" && verb == "run" ? "auto" : target] }
        if UserDefaults.standard.bool(forKey: "build.release") { args.append("-r") }
        run(verb + (target.isEmpty ? "" : " · \(peer(target)?.name ?? target)"), args, icon: "hammer")
    }

    func runSelected() { runProject("run") }

    func stopActive() { activeSessionObject?.stop() }

    /// Runs a devcmd command in the terminal panel.
    @discardableResult
    func run(_ title: String, _ args: [String], in dir: URL? = nil, icon: String = "terminal", refreshAfter: Bool = false) -> Session {
        let s = Session(title: title, args: args, dir: dir ?? project, icon: icon)
        if refreshAfter {
            s.onExit = { [weak self] _ in Task { await self?.refresh() } }
        }
        sessions.append(s)
        activeSession = s.id
        panelOpen = true
        s.start()
        return s
    }

    /// Runs another tool (docker) in the terminal panel.
    @discardableResult
    func runTool(_ title: String, _ program: String, _ args: [String], in dir: URL? = nil, icon: String = "terminal", refreshAfter: (() -> Void)? = nil) -> Session {
        let s = Session(title: title, args: args, dir: dir, icon: icon, program: program)
        if let refreshAfter { s.onExit = { _ in refreshAfter() } }
        sessions.append(s)
        activeSession = s.id
        panelOpen = true
        s.start()
        return s
    }

    /// A short command whose output does not matter (toggles); errors show as a notice.
    func quick(_ args: [String], success: String? = nil, in dir: URL? = nil) async {
        do {
            _ = try await CLI.output(args, in: dir ?? project)
            if let success { show(success) }
        } catch {
            show(error.localizedDescription, error: true)
        }
        await refresh()
    }

    /// Sends this Mac's clipboard to a device, or fetches the device's.
    func clipboard(to slug: String) async {
        let text = NSPasteboard.general.string(forType: .string) ?? ""
        guard !text.isEmpty else { show("The clipboard holds no text", error: true); return }
        do {
            _ = try await CLI.output(["clip", "--to", slug], input: Data(text.utf8))
            show("Clipboard sent to \(peer(slug)?.name ?? slug)")
        } catch { show(error.localizedDescription, error: true) }
    }

    func clipboard(from slug: String) async {
        do {
            let data = try await CLI.output(["clip", "--from", slug])
            let text = String(decoding: data, as: UTF8.self)
            NSPasteboard.general.clearContents()
            NSPasteboard.general.setString(text, forType: .string)
            show("Clipboard of \(peer(slug)?.name ?? slug) copied here (\(text.count) characters)")
        } catch { show(error.localizedDescription, error: true) }
    }

    func show(_ text: String, error: Bool = false) {
        let n = Notice(text: text, error: error)
        notice = n
        DispatchQueue.main.asyncAfter(deadline: .now() + (error ? 7 : 3.5)) { [weak self] in
            if self?.notice?.id == n.id { self?.notice = nil }
        }
    }

    func closeSession(_ s: Session) {
        s.stop()
        sessions.removeAll { $0.id == s.id }
        if activeSession == s.id { activeSession = sessions.last?.id }
    }

    func chooseProject() {
        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.prompt = "Open Project"
        panel.message = "The folder of the project to build, test or hand off"
        if panel.runModal() == .OK, let url = panel.url { project = url }
    }

    /// Asks before something that cannot be undone.
    func confirm(_ title: String, _ message: String, button: String, destructive: Bool = true) -> Bool {
        let a = NSAlert()
        a.messageText = title
        a.informativeText = message
        a.alertStyle = destructive ? .critical : .warning
        a.addButton(withTitle: button)
        a.addButton(withTitle: "Cancel")
        if destructive, #available(macOS 11, *) { a.buttons.first?.hasDestructiveAction = true }
        return a.runModal() == .alertFirstButtonReturn
    }
}
