import AppKit
import SwiftUI

@main
struct DevcmdApp: App {
    @NSApplicationDelegateAdaptor(AppDelegate.self) var delegate
    @StateObject private var store = Store()

    var body: some Scene {
        WindowGroup("devcmd") {
            ContentView()
                .environmentObject(store)
                .frame(minWidth: 980, minHeight: 620)
                .preferredColorScheme(.dark)
        }
        .windowStyle(.hiddenTitleBar)
        .commands {
            CommandGroup(replacing: .newItem) {
                Button("Open Project…") { store.chooseProject() }.keyboardShortcut("o")
            }
            CommandMenu("Go") {
                Button("Dashboard") { store.open(.dashboard) }.keyboardShortcut("1")
                Button("Build & Test") { store.open(.build) }.keyboardShortcut("2")
                Button("Docker") { store.open(.docker) }.keyboardShortcut("3")
                Button("Ports") { store.open(.ports) }.keyboardShortcut("4")
                Button("Logs") { store.open(.logs) }.keyboardShortcut("5")
                Button("Vaults") { store.open(.vaults) }.keyboardShortcut("6")
                Divider()
                Button("Refresh") { Task { await store.refresh() } }.keyboardShortcut("r")
                Button(store.panelOpen ? "Hide Terminal" : "Show Terminal") { store.panelOpen.toggle() }.keyboardShortcut("j")
                Button(store.sidebarOpen ? "Hide Sidebar" : "Show Sidebar") { withAnimation { store.sidebarOpen.toggle() } }.keyboardShortcut("s", modifiers: [.command, .control])
            }
        }
        Settings {
            SettingsView().environmentObject(store).preferredColorScheme(.dark)
        }
    }
}

final class AppDelegate: NSObject, NSApplicationDelegate {
    func applicationDidFinishLaunching(_ notification: Notification) {
        if let i = CommandLine.arguments.firstIndex(of: "--snapshot"), i + 1 < CommandLine.arguments.count {
            snapshotMode = true
            NSApp.setActivationPolicy(.prohibited)
            NSApp.windows.forEach { $0.orderOut(nil) }
            print("snapshot → \(CommandLine.arguments[i + 1])"); fflush(stdout)
            Task { await Snapshot.run(dir: CommandLine.arguments[i + 1]) }
            return
        }
        if CommandLine.arguments.contains("--selftest") {
            Task { await SelfTest.run() }
            return
        }
        // Started from the command line (swift run): become a regular app.
        NSApp.setActivationPolicy(.regular)
        NSApp.activate(ignoringOtherApps: true)
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { !snapshotMode && !CommandLine.arguments.contains("--selftest") }
}

struct SettingsView: View {
    @EnvironmentObject var store: Store
    @AppStorage("devcmdPath") private var path = ""

    var body: some View {
        Form {
            Section {
                TextField("devcmd binary", text: $path, prompt: Text(CLI.executable?.path ?? "/opt/homebrew/bin/devcmd"))
                Text("Leave empty to use devcmd from your shell's PATH.").font(.caption).foregroundStyle(.secondary)
                if let exe = CLI.executable {
                    LabeledContent("In use", value: exe.path)
                } else {
                    Text("devcmd was not found.").foregroundStyle(.red)
                }
            }
        }
        .formStyle(.grouped)
        .frame(width: 480, height: 200)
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

/// `Devcmd --snapshot <dir>`: renders pages to PNG files (for checking the design).
enum Snapshot {
    @MainActor static func run(dir: String) async {
        NSApp.windows.forEach { $0.orderOut(nil) }
        snapshotMode = true
        let store = Store()
        await store.refresh()
        let pages: [(String, Page)] = [("dashboard", .dashboard), ("device", .device("local")), ("build", .build), ("docker", .docker), ("sharing", .sharing), ("security", .security), ("schedules", .schedules), ("ports", .ports)]
        for (name, page) in pages {
            store.open(page)
            try? await Task.sleep(nanoseconds: 300_000_000)
            let view = ContentView().environmentObject(store).frame(width: 1400, height: 880).preferredColorScheme(.dark).environment(\.colorScheme, .dark)
            let r = ImageRenderer(content: view)
            r.scale = 1.5
            if let img = r.nsImage, let tiff = img.tiffRepresentation, let rep = NSBitmapImageRep(data: tiff), let png = rep.representation(using: .png, properties: [:]) {
                try? png.write(to: URL(fileURLWithPath: dir).appendingPathComponent("\(name).png"))
                print("wrote \(name).png"); fflush(stdout)
            } else {
                print("could not render \(name)")
            }
        }
        exit(0)
    }
}
