import SwiftUI

/// Build, test, run, split tests, remote commands and debugging.
struct BuildView: View {
    @EnvironmentObject var store: Store
    @AppStorage("build.on") private var on = ""
    @AppStorage("build.release") private var release = false
    @AppStorage("build.args") private var extra = ""
    @State private var remoteCommand = ""
    @State private var debugVSCode = true

    var body: some View {
        PageScaffold(title: "Build & Test", subtitle: store.project?.path, symbol: "hammer", tint: Theme.yellow) {
            EmptyView()
        } content: {
            ProjectBanner()
            Card {
                SectionHeader(title: "Where")
                HStack(spacing: 14) {
                    DevicePicker(selection: $on, allowAuto: true, allowAll: true, buildDevicesOnly: true)
                    Toggle("Release", isOn: $release).toggleStyle(.checkbox)
                    Field(placeholder: "extra arguments, e.g. -v ./pkg/...", text: $extra, mono: true)
                }
                Text(on == "all" ? "Runs on every build device at once; laptops on battery are left out." : on == "auto" ? "Picks the least busy build device (load, memory, running jobs, battery)." : "Without a choice: the only device that accepts builds.")
                    .font(.system(size: 11)).foregroundStyle(Theme.textFaint)
            }
            Card {
                SectionHeader(title: "Run")
                HStack(spacing: 8) {
                    PillButton(title: "Build", symbol: "hammer.fill", prominent: true) { go("build") }
                    PillButton(title: "Test", symbol: "checkmark.diamond", prominent: true, tint: Theme.green) { go("test") }
                    PillButton(title: "Run", symbol: "play.fill") { go("run") }
                    PillButton(title: "Watch tests", symbol: "eye") { go("test", watch: true) }
                    PillButton(title: "Split tests across devices", symbol: "square.split.2x1") { split() }
                }
            }
            Card {
                SectionHeader(title: "Any command in the project")
                HStack(spacing: 8) {
                    Field(placeholder: "make check && ./scripts/lint.sh", text: $remoteCommand, mono: true)
                    PillButton(title: "Run there", symbol: "chevron.right.2") {
                        guard !remoteCommand.isEmpty else { return }
                        store.run("remote", ["remote"] + onArgs(on) + ["--", remoteCommand], icon: "chevron.right.2")
                    }
                }
            }
            Card {
                SectionHeader(title: "Debugging")
                Text("Starts the program under its debugger there (dlv, debugpy, node --inspect, gdbserver/lldb, JDWP) and forwards the port here.")
                    .font(.system(size: 11.5)).foregroundStyle(Theme.textDim)
                HStack(spacing: 8) {
                    Toggle("Add VS Code attach configuration", isOn: $debugVSCode).toggleStyle(.checkbox)
                    PillButton(title: "Debug", symbol: "ladybug") {
                        store.run("debug", ["debug"] + onArgs(on == "all" || on == "auto" ? "" : on) + (debugVSCode ? ["--vscode"] : []) + argsTail, icon: "ladybug")
                    }
                }
            }
        }
    }

    private var argsTail: [String] {
        let words = shellWords(extra)
        return words.isEmpty ? [] : ["--"] + words
    }

    private func go(_ verb: String, watch: Bool = false) {
        guard store.project != nil else { store.chooseProject(); return }
        var args = [verb] + onArgs(on)
        if release { args.append("-r") }
        if watch { args.append("--watch") }
        store.run(verb + (on.isEmpty ? "" : " · \(on)"), args + argsTail, icon: "hammer")
    }

    private func split() {
        guard store.project != nil else { store.chooseProject(); return }
        let target = on.isEmpty || on == "auto" ? [] : ["--on", on]
        store.run("test --split", ["test", "--split"] + target + argsTail, icon: "square.split.2x1")
    }
}

struct BenchView: View {
    @EnvironmentObject var store: Store
    @State private var devices: Set<String> = []
    @State private var args = ""
    @State private var timeMode = false
    @State private var runs = 3

    var body: some View {
        PageScaffold(title: "Benchmarks", subtitle: "the same benchmark on several devices, side by side", symbol: "speedometer", tint: Theme.yellow) {
            EmptyView()
        } content: {
            ProjectBanner()
            Card {
                SectionHeader(title: "Devices", detail: devices.isEmpty ? "all build devices" : nil)
                DeviceChecklist(selection: $devices)
            }
            Card {
                SectionHeader(title: "What")
                Picker("", selection: $timeMode) {
                    Text("Project benchmarks (go test -bench, cargo bench, pytest-benchmark, jmh …)").tag(false)
                    Text("Wall time of a command").tag(true)
                }
                .pickerStyle(.radioGroup)
                .labelsHidden()
                HStack(spacing: 8) {
                    Field(placeholder: timeMode ? "command, e.g. ./scripts/import.sh big.csv" : "arguments for the benchmark tool", text: $args, mono: true)
                    if timeMode {
                        Stepper("\(runs) runs", value: $runs, in: 1...20).font(.system(size: 12)).foregroundStyle(Theme.text)
                    }
                    PillButton(title: "Compare", symbol: "chart.bar.xaxis", prominent: true) {
                        var a = ["bench"]
                        if !devices.isEmpty { a += ["--on", devices.sorted().joined(separator: ",")] }
                        if timeMode { a += ["--time", "--runs", "\(runs)"] }
                        let words = shellWords(args)
                        if !words.isEmpty { a += ["--"] + words }
                        store.run("bench", a, icon: "speedometer")
                    }
                    .disabled(timeMode && args.isEmpty)
                }
            }
            Text("The comparison table appears in the terminal panel; the fastest device is green, the others show the factor.")
                .font(.system(size: 11.5)).foregroundStyle(Theme.textFaint)
        }
    }
}

/// Checkboxes for paired devices (→ `--on a,b`).
struct DeviceChecklist: View {
    @EnvironmentObject var store: Store
    @Binding var selection: Set<String>

    var body: some View {
        FlowLayout(spacing: 8) {
            ForEach(store.overview.filter { !$0.isLocal }) { o in
                let slug = o.slug ?? ""
                let on = selection.contains(slug)
                Button {
                    if on { selection.remove(slug) } else { selection.insert(slug) }
                } label: {
                    HStack(spacing: 6) {
                        Image(systemName: on ? "checkmark.circle.fill" : "circle").foregroundStyle(on ? Theme.accent : Theme.textFaint)
                        Text(o.name).foregroundStyle(Theme.text)
                        Text(o.platform).foregroundStyle(Theme.textFaint)
                        if !o.acceptsBuilds { Text("no builds").foregroundStyle(Theme.yellow) }
                        if !o.online { Text("offline").foregroundStyle(Theme.textFaint) }
                    }
                    .font(.system(size: 12))
                    .padding(.horizontal, 10).padding(.vertical, 6)
                    .background(Capsule().fill(on ? Theme.selection : Theme.chip))
                }
                .buttonStyle(.plain)
            }
        }
    }
}

struct ReleaseView: View {
    @EnvironmentObject var store: Store
    @State private var devices: Set<String> = []
    @State private var archive = true
    @State private var out = ""

    var body: some View {
        PageScaffold(title: "Release builds", subtitle: "one device per platform, in parallel", symbol: "shippingbox", tint: Theme.yellow) {
            EmptyView()
        } content: {
            ProjectBanner()
            Card {
                SectionHeader(title: "Platforms")
                let platforms = Dictionary(grouping: store.overview.filter { $0.acceptsBuilds || $0.isLocal }, by: \.platform)
                ForEach(platforms.keys.sorted(), id: \.self) { p in
                    HStack(spacing: 8) {
                        Image(systemName: p.contains("macos") ? "applelogo" : "server.rack").foregroundStyle(Theme.textDim).frame(width: 16)
                        Text(p).font(Theme.mono).foregroundStyle(Theme.text)
                        Text(platforms[p]!.map(\.name).joined(separator: ", ")).font(.system(size: 11.5)).foregroundStyle(Theme.textFaint)
                    }
                }
                Text("Only some devices:").font(.system(size: 11.5)).foregroundStyle(Theme.textDim)
                DeviceChecklist(selection: $devices)
            }
            Card {
                SectionHeader(title: "Output")
                HStack(spacing: 8) {
                    Field(placeholder: "dist/ in the project", text: $out, mono: true)
                    PillButton(title: "Choose…", symbol: "folder") {
                        if let u = pickPaths(files: false, multiple: false).first { out = u.path }
                    }
                    Toggle("tar.gz per platform", isOn: $archive).toggleStyle(.checkbox)
                }
                HStack {
                    PillButton(title: "Build release", symbol: "shippingbox.fill", prominent: true) {
                        var a = ["release"]
                        if !devices.isEmpty { a += ["--on", devices.sorted().joined(separator: ",")] }
                        if archive { a.append("--archive") }
                        if !out.isEmpty { a += ["--out", out] }
                        store.run("release", a, icon: "shippingbox")
                    }
                    PillButton(title: "Show in Finder", symbol: "folder") {
                        let dir = out.isEmpty ? store.project?.appendingPathComponent("dist") : URL(fileURLWithPath: out)
                        if let dir { NSWorkspace.shared.open(dir) }
                    }
                }
            }
        }
    }
}

struct ProfileView: View {
    @EnvironmentObject var store: Store
    @State private var on = ""
    @State private var seconds = 30
    @State private var args = ""

    var body: some View {
        PageScaffold(title: "Profiling", subtitle: "perf, Instruments, py-spy or --cpu-prof there – the result here", symbol: "flame", tint: Theme.yellow) {
            EmptyView()
        } content: {
            ProjectBanner()
            Card {
                HStack(spacing: 14) {
                    DevicePicker(selection: $on, buildDevicesOnly: true)
                    Stepper("stop after \(seconds) s", value: $seconds, in: 5...600, step: 5).font(.system(size: 12)).foregroundStyle(Theme.text)
                }
                Field(placeholder: "program arguments (Python/Node: the script)", text: $args, mono: true)
                HStack {
                    PillButton(title: "Profile", symbol: "flame.fill", prominent: true, tint: Theme.red) {
                        var a = ["profile"] + onArgs(on) + ["--seconds", "\(seconds)"]
                        let w = shellWords(args)
                        if !w.isEmpty { a += ["--"] + w }
                        store.run("profile", a, icon: "flame")
                    }
                    PillButton(title: "Open results folder", symbol: "folder") {
                        if let d = store.project?.appendingPathComponent(".devcmd/profile") { NSWorkspace.shared.open(d) }
                    }
                }
                Text("Rust, Go and Swift: perf (Linux, flamegraph SVG) or Instruments (macOS, .trace). Python: py-spy flamegraph or cProfile. Node.js: .cpuprofile for Chrome DevTools.")
                    .font(.system(size: 11.5)).foregroundStyle(Theme.textFaint)
            }
        }
    }
}

struct DevContainerView: View {
    @EnvironmentObject var store: Store
    @State private var on = ""
    @State private var command = ""

    var body: some View {
        PageScaffold(title: "Dev Container", subtitle: "devcontainer.json on another device's Docker engine", symbol: "cube.transparent", tint: Theme.yellow) {
            EmptyView()
        } content: {
            ProjectBanner()
            if store.projectInfo?.devcontainer == false {
                Card {
                    Label("This project has no .devcontainer/devcontainer.json", systemImage: "info.circle").font(.system(size: 12)).foregroundStyle(Theme.yellow)
                }
            }
            Card {
                DevicePicker(selection: $on)
                HStack(spacing: 8) {
                    PillButton(title: "Up", symbol: "play.fill", prominent: true) { store.run("devcontainer up", ["devcontainer", "up"] + onArgs(on), icon: "cube.transparent") }
                    PillButton(title: "Rebuild", symbol: "arrow.triangle.2.circlepath") { store.run("devcontainer up", ["devcontainer", "up", "--rebuild"] + onArgs(on), icon: "cube.transparent") }
                    PillButton(title: "Sync files", symbol: "arrow.up.doc") { store.run("devcontainer sync", ["devcontainer", "sync"] + onArgs(on), icon: "cube.transparent") }
                    PillButton(title: "Shell", symbol: "terminal") { CLI.openInTerminal(["devcontainer", "shell"] + onArgs(on), in: store.project, title: "dev container") }
                    PillButton(title: "Down", symbol: "stop.fill", tint: Theme.red) { store.run("devcontainer down", ["devcontainer", "down"] + onArgs(on), icon: "cube.transparent") }
                }
                HStack(spacing: 8) {
                    Field(placeholder: "command in the container, e.g. cargo test", text: $command, mono: true)
                    PillButton(title: "Run", symbol: "chevron.right.2") {
                        let w = shellWords(command)
                        guard !w.isEmpty else { return }
                        store.run("devcontainer", ["devcontainer", "shell"] + onArgs(on) + ["--"] + w, icon: "cube.transparent")
                    }
                }
            }
        }
    }
}

struct HandoffView: View {
    @EnvironmentObject var store: Store
    @State private var to = ""
    @State private var env = false

    var body: some View {
        PageScaffold(title: "Handoff", subtitle: "continue the current work on another device", symbol: "arrow.left.arrow.right", tint: Theme.yellow) {
            EmptyView()
        } content: {
            ProjectBanner()
            Card {
                SectionHeader(title: "Send this project's work in progress")
                DevicePicker(selection: $to, label: "to", allowDefault: false)
                ToggleRow(title: "Include .env files", detail: "Ignored .env, .env.*, .envrc – secrets; deleted here once picked up", on: $env)
                PillButton(title: "Hand off", symbol: "arrow.right.circle.fill", prominent: true, disabled: to.isEmpty || store.project == nil) {
                    store.run("handoff → \(to)", ["handoff", to] + (env ? ["--env"] : []), icon: "arrow.left.arrow.right", refreshAfter: true)
                }
            }
            SectionHeader(title: "Waiting here", detail: "\(store.state?.handoffs.count ?? 0)")
            if store.state?.handoffs.isEmpty ?? true {
                Text("No handoffs waiting. On the other device: devcmd handoff \(store.state?.device.slug ?? "<this device>")").font(.system(size: 12)).foregroundStyle(Theme.textFaint)
            }
            ForEach(store.state?.handoffs ?? []) { h in
                Card {
                    HStack {
                        Image(systemName: "tray.and.arrow.down").foregroundStyle(Theme.yellow)
                        VStack(alignment: .leading, spacing: 2) {
                            Text(h.shortRepo).font(.system(size: 13, weight: .semibold)).foregroundStyle(Theme.text)
                            Text("\(h.branch ?? "detached") · from \(h.fromName) · \(h.files) changed file(s) · \(relativeTime(h.time))").font(.system(size: 11.5)).foregroundStyle(Theme.textDim)
                        }
                        Spacer()
                        PillButton(title: "Pick up in project", symbol: "arrow.down.circle") {
                            store.run("pickup", ["pickup", h.shortRepo], icon: "arrow.down.circle", refreshAfter: true)
                        }
                        PillButton(title: "Clone to…", symbol: "folder") {
                            if let dir = pickPaths(files: false, multiple: false, prompt: "Clone here").first {
                                store.run("pickup", ["pickup", h.shortRepo, "--dir", dir.path], in: dir, icon: "arrow.down.circle", refreshAfter: true)
                            }
                        }
                    }
                }
            }
        }
    }
}
