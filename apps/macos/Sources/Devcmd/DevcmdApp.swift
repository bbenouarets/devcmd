import AppKit
import SwiftUI

@main
struct DevcmdApp: App {
    @NSApplicationDelegateAdaptor(AppDelegate.self) var delegate
    @StateObject private var store = Store()
    @AppStorage("menuBar") private var menuBar = true

    var body: some Scene {
        WindowGroup("devcmd", id: "main") {
            ContentView()
                .environmentObject(store)
                .frame(minWidth: 980, minHeight: 620)
                .onAppear { Snapshot.store = store }
        }
        .windowToolbarStyle(.unified)
        .commands {
            SidebarCommands()
            ToolbarCommands()
            CommandGroup(replacing: .newItem) {
                Button("Open Project…") { store.chooseProject() }.keyboardShortcut("o")
            }
            CommandMenu("Product") {
                Button("Run") { store.runProject("run") }.keyboardShortcut("r")
                Button("Build") { store.runProject("build") }.keyboardShortcut("b")
                Button("Test") { store.runProject("test") }.keyboardShortcut("u")
                Button("Stop") { store.stopActive() }.keyboardShortcut(".")
            }
            CommandMenu("Navigate") {
                Button("Dashboard") { store.open(.dashboard) }.keyboardShortcut("1")
                Button("Build & Test") { store.open(.build) }.keyboardShortcut("2")
                Button("Docker") { store.open(.docker) }.keyboardShortcut("3")
                Button("Ports") { store.open(.ports) }.keyboardShortcut("4")
                Button("Logs") { store.open(.logs) }.keyboardShortcut("5")
                Button("Vaults") { store.open(.vaults) }.keyboardShortcut("6")
                Divider()
                Button("Close Tab") { store.close(store.page) }.keyboardShortcut("w", modifiers: [.command, .shift])
            }
            CommandGroup(after: .toolbar) {
                Button(store.panelOpen ? "Hide Output Area" : "Show Output Area") { withAnimation { store.panelOpen.toggle() } }
                    .keyboardShortcut("y", modifiers: [.command, .shift])
                Button("Refresh") { store.reloadAll() }.keyboardShortcut("r", modifiers: [.command, .shift])
            }
        }
        Settings {
            SettingsView().environmentObject(store)
        }
        MenuBarExtra("devcmd", systemImage: "point.3.connected.trianglepath.dotted", isInserted: $menuBar) {
            MenuBarView().environmentObject(store)
        }
        .menuBarExtraStyle(.window)
    }
}

final class AppDelegate: NSObject, NSApplicationDelegate {
    func applicationDidFinishLaunching(_ notification: Notification) {
        if let i = CommandLine.arguments.firstIndex(of: "--icon"), i + 1 < CommandLine.arguments.count {
            AppIcon.writeIconset(CommandLine.arguments[i + 1])
            exit(0)
        }
        // `swift run` has no bundle and no .icns – draw the logo instead.
        if !Bundle.main.bundlePath.hasSuffix(".app") {
            NSApp.applicationIconImage = AppIcon.image(size: 512)
        }
        if let i = CommandLine.arguments.firstIndex(of: "--snapshot"), i + 1 < CommandLine.arguments.count {
            snapshotMode = true
            NSApp.setActivationPolicy(.accessory)
            NSApp.windows.forEach { $0.alphaValue = 0 }
            print("snapshot → \(CommandLine.arguments[i + 1])"); fflush(stdout)
            Task { await Snapshot.run(dir: CommandLine.arguments[i + 1]) }
            return
        }
        Notifier.shared.setUp()
        if CommandLine.arguments.contains("--selftest") {
            Task { await SelfTest.run() }
            return
        }
        // Started from the command line (swift run): become a regular app.
        if !CommandLine.arguments.contains("--snapshot") { NSApp.setActivationPolicy(.regular) }
        NSApp.activate(ignoringOtherApps: true)
    }

    /// With the menu bar extra, closing the window keeps devcmd running there.
    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
        !snapshotMode && !CommandLine.arguments.contains("--selftest") && !(UserDefaults.standard.object(forKey: "menuBar") as? Bool ?? true)
    }
}

struct SettingsView: View {
    @EnvironmentObject var store: Store
    @AppStorage("devcmdPath") private var path = ""
    @AppStorage("menuBar") private var menuBar = true
    @AppStorage("notify") private var notify = true
    @State private var checkingUpdate = false

    var body: some View {
        Form {
            Section {
                HStack(spacing: 8) {
                    TextField("devcmd binary", text: $path, prompt: Text(CLI.executable?.path ?? "/opt/homebrew/bin/devcmd"))
                    Button("Browse…") {
                        if let file = pickPaths(folders: false, files: true, multiple: false, prompt: "Choose devcmd").first {
                            path = file.path
                        }
                    }
                    if !path.isEmpty {
                        Button("Reset") { path = "" }
                    }
                }
                if let exe = CLI.executable {
                    LabeledContent("Active binary") {
                        HStack(spacing: 6) {
                            Text(exe.path)
                                .font(Theme.monoSmall)
                                .foregroundStyle(.secondary)
                                .lineLimit(1)
                                .truncationMode(.middle)
                                .textSelection(.enabled)
                            RowAction(symbol: "folder", help: "Show in Finder") {
                                NSWorkspace.shared.activateFileViewerSelecting([exe])
                            }
                        }
                    }
                } else {
                    Label("devcmd was not found in PATH or at the configured path.", systemImage: "exclamationmark.triangle.fill")
                        .font(.callout)
                        .foregroundStyle(Theme.red)
                }
            } header: {
                Text("CLI Binary")
            } footer: {
                Text("Leave empty to automatically use devcmd from your login shell's PATH.")
            }

            Section("Application") {
                Toggle("Show devcmd in the menu bar", isOn: $menuBar)
                Toggle("Notifications for finished builds and offline devices", isOn: $notify)
                LabeledContent("Version") {
                    HStack(spacing: 8) {
                        if let u = store.update {
                            if u.available {
                                Text(u.current).foregroundStyle(.secondary).monospacedDigit()
                                Button("Update to \(u.latest ?? "")") { store.installUpdate() }
                                    .buttonStyle(.borderedProminent)
                                    .controlSize(.small)
                                    .disabled(store.updating)
                            } else {
                                Text("\(u.current) · up to date").foregroundStyle(.secondary)
                                Button("Check") {
                                    Task {
                                        checkingUpdate = true
                                        await store.checkUpdate()
                                        checkingUpdate = false
                                    }
                                }
                                .controlSize(.small)
                                .disabled(checkingUpdate)
                            }
                        } else {
                            Text(store.state?.device.version ?? "Unknown").foregroundStyle(.secondary)
                        }
                    }
                }
            }

            Section {
                if let d = store.state?.device {
                    LabeledContent("Status") { ServiceStatus(device: d, controls: false) }
                    LabeledContent("Service control") {
                        HStack(spacing: 8) {
                            if d.serviceInstalled {
                                Button("Restart") {
                                    store.run("service install", ["service", "install"], refreshAfter: true)
                                }
                                Button("Stop and Remove", role: .destructive) {
                                    if store.confirm("Stop the background service?", "Sync, sharing and incoming connections stop until it is installed again. The app keeps working.", button: "Stop") {
                                        store.run("service uninstall", ["service", "uninstall"], refreshAfter: true)
                                    }
                                }
                            } else {
                                Button("Install and Start") {
                                    store.run("service install", ["service", "install"], refreshAfter: true)
                                }
                                .buttonStyle(.borderedProminent)
                            }
                        }
                    }
                } else {
                    Text("Connect to devcmd to inspect background service status.")
                        .foregroundStyle(.secondary)
                }
            } header: {
                Text("Background Service")
            } footer: {
                Text("The launchd service runs devcmd's server, sync and schedules with or without this app. Quitting the app does not stop it.")
            }
        }
        .formStyle(.grouped)
        .frame(width: 540)
        .fixedSize(horizontal: false, vertical: true)
        .onChange(of: path) { _, _ in Task { await store.refresh() } }
    }
}

/// `Devcmd --selftest`: decodes every query of the installed devcmd and exits.
enum SelfTest {
    @MainActor static func run() async {
        var failed = false
        let fixtures = ProcessInfo.processInfo.environment["DEVCMD_FIXTURES"]
        func check<T: Decodable>(_ name: String, _ arg: String? = nil, _ type: T.Type) async {
            do {
                let v: T
                if let fixtures {
                    let data = try Data(contentsOf: URL(fileURLWithPath: fixtures).appendingPathComponent("\(name).json"))
                    v = try CLI.decoder.decode(T.self, from: data)
                } else {
                    v = try await CLI.query(name, arg)
                }
                print("ok   \(name) \(arg ?? "")  \(String(describing: v).prefix(140))")
            } catch {
                failed = true
                print("FAIL \(name) \(arg ?? ""): \(error)")
            }
        }
        print("devcmd: \(CLI.executable?.path ?? "not found")")
        await check("state", nil, AppState.self)
        await check("overview", nil, [Overview].self)
        await check("containers", nil, ContainerList.self)
        await check("ports", nil, PortList.self)
        await check("log-sources", nil, LogSources.self)
        await check("repos", nil, [Repo].self)
        await check("project", FileManager.default.currentDirectoryPath, ProjectInfo.self)
        await check("clean", NSTemporaryDirectory(), CleanScan.self)
        exit(failed ? 1 : 0)
    }
}

/// `Devcmd --snapshot <dir>`: renders the real window (invisible) to PNG files.
enum Snapshot {
    @MainActor static func run(dir: String) async {
        try? await Task.sleep(nanoseconds: 1_500_000_000)
        guard let window = NSApp.windows.first(where: { $0.contentView != nil && $0.className.contains("Window") }) else {
            print("no window"); exit(1)
        }
        window.alphaValue = 0
        window.setContentSize(NSSize(width: 1380, height: 860))
        guard let store = Snapshot.store else { print("no store"); exit(1) }
        await store.refresh()
        let pages: [(String, Page)] = [("dashboard", .dashboard), ("device", .device("local")), ("build", .build), ("docker", .docker), ("sharing", .sharing), ("security", .security), ("schedules", .schedules), ("ports", .ports), ("vaults", .vaults), ("storage", .storage)]
        for (name, page) in pages {
            if name == "docker" { store.run("version", ["--version"], icon: "info.circle") }
            store.open(page)
            try? await Task.sleep(nanoseconds: 900_000_000)
            for appearance in [NSAppearance.Name.darkAqua, .aqua] {
                NSApp.appearance = NSAppearance(named: appearance)
                window.appearance = NSAppearance(named: appearance)
                window.display()
                try? await Task.sleep(nanoseconds: 900_000_000)
                guard let view = window.contentView?.superview ?? window.contentView else { continue }
                view.layoutSubtreeIfNeeded()
                guard let rep = view.bitmapImageRepForCachingDisplay(in: view.bounds) else { continue }
                view.cacheDisplay(in: view.bounds, to: rep)
                let suffix = appearance == .aqua ? "-light" : ""
                if let png = rep.representation(using: .png, properties: [:]) {
                    try? png.write(to: URL(fileURLWithPath: dir).appendingPathComponent("\(name)\(suffix).png"))
                    print("wrote \(name)\(suffix).png"); fflush(stdout)
                }
            }
        }
        exit(0)
    }

    @MainActor static weak var store: Store?
}
