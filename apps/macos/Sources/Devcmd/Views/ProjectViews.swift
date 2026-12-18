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
                SectionHeader(title: "Destination & Options")
                HStack(spacing: 14) {
                    DevicePicker(selection: $on, allowAuto: true, allowAll: true, buildDevicesOnly: true)
                    Toggle("Release", isOn: $release)
                        .toggleStyle(.checkbox)
                        .help("Pass -r for an optimised release build")
                    Field(placeholder: "extra arguments, e.g. -v ./pkg/...", text: $extra, mono: true)
                        .onSubmit { go("build") }
                }
                Text(on == "all"
                     ? "Runs on every build device at once; laptops on battery are left out."
                     : on == "auto"
                     ? "Picks the least busy build device based on load, memory, running jobs and battery."
                     : "Without a selection, uses the only paired device that accepts builds.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
            Card {
                SectionHeader(title: "Actions")
                FlowLayout(spacing: 8) {
                    PillButton(title: "Build", symbol: "hammer.fill", prominent: true) { go("build") }
                    PillButton(title: "Test", symbol: "checkmark.diamond", prominent: true, tint: Theme.green) { go("test") }
                    PillButton(title: "Run", symbol: "play.fill") { go("run") }
                    PillButton(title: "Watch tests", symbol: "eye") { go("test", watch: true) }
                    PillButton(title: "Split tests across devices", symbol: "square.split.2x1") { split() }
                }
            }
            Card {
                SectionHeader(title: "Run Any Command in Project")
                HStack(spacing: 8) {
                    Field(placeholder: "make check && ./scripts/lint.sh", text: $remoteCommand, mono: true)
                        .onSubmit { runRemote() }
                    PillButton(title: "Run there", symbol: "chevron.right.2", disabled: remoteCommand.isEmpty) {
                        runRemote()
                    }
                }
            }
            Card {
                SectionHeader(title: "Remote Debugging")
                Text("Starts the program under its debugger there (dlv, debugpy, node --inspect, gdbserver/lldb, JDWP) and forwards the port here.")
                    .font(.callout)
                    .foregroundStyle(.secondary)
                HStack(spacing: 12) {
                    Toggle("Add VS Code attach configuration", isOn: $debugVSCode).toggleStyle(.checkbox)
                    Spacer()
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

    private func runRemote() {
        guard !remoteCommand.isEmpty else { return }
        store.run("remote", ["remote"] + onArgs(on) + ["--", remoteCommand], icon: "chevron.right.2")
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
        PageScaffold(title: "Benchmarks", subtitle: "Run the same benchmark on several devices, side by side", symbol: "speedometer", tint: Theme.yellow) {
            EmptyView()
        } content: {
            ProjectBanner()
            Card {
                SectionHeader(title: "Devices", detail: devices.isEmpty ? "All build devices" : plural(devices.count, "selected"))
                DeviceChecklist(selection: $devices)
            }
            Card {
                SectionHeader(title: "Benchmark")
                Picker("Mode", selection: $timeMode) {
                    Text("Project benchmarks (go test -bench, cargo bench, pytest-benchmark, jmh…)").tag(false)
                    Text("Wall time of a command").tag(true)
                }
                .pickerStyle(.radioGroup)
                .labelsHidden()
                HStack(spacing: 8) {
                    Field(placeholder: timeMode ? "command, e.g. ./scripts/import.sh big.csv" : "arguments for the benchmark tool", text: $args, mono: true)
                        .onSubmit { runBench() }
                    if timeMode {
                        Stepper(plural(runs, "run"), value: $runs, in: 1...20).font(.body.monospacedDigit())
                    }
                    PillButton(title: "Compare", symbol: "chart.bar.xaxis", prominent: true, disabled: timeMode && args.isEmpty) {
                        runBench()
                    }
                }
                Text("The comparison table appears in the output area; the fastest device is highlighted in green.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
        }
    }

    private func runBench() {
        guard !(timeMode && args.isEmpty) else { return }
        var a = ["bench"]
        if !devices.isEmpty { a += ["--on", devices.sorted().joined(separator: ",")] }
        if timeMode { a += ["--time", "--runs", "\(runs)"] }
        let words = shellWords(args)
        if !words.isEmpty { a += ["--"] + words }
        store.run("bench", a, icon: "speedometer")
    }
}

/// Checkboxes for paired devices (→ `--on a,b`).
struct DeviceChecklist: View {
    @EnvironmentObject var store: Store
    @Binding var selection: Set<String>

    var body: some View {
        let remotes = store.overview.filter { !$0.isLocal }
        if remotes.isEmpty {
            Text("No paired devices available.").font(.callout).foregroundStyle(.secondary)
        } else {
            FlowLayout(spacing: 8) {
                ForEach(remotes) { o in
                    DeviceChecklistPill(overview: o, selected: selection.contains(o.slug ?? "")) {
                        let slug = o.slug ?? ""
                        if selection.contains(slug) { selection.remove(slug) } else { selection.insert(slug) }
                    }
                }
            }
        }
    }
}

private struct DeviceChecklistPill: View {
    let overview: Overview
    let selected: Bool
    let toggle: () -> Void
    @State private var hover = false

    var body: some View {
        Button(action: toggle) {
            HStack(spacing: 6) {
                Image(systemName: selected ? "checkmark.circle.fill" : "circle")
                    .foregroundStyle(selected ? AnyShapeStyle(Color.accentColor) : AnyShapeStyle(.tertiary))
                Text(overview.name).fontWeight(.medium).foregroundStyle(.primary)
                Text(overview.platform).foregroundStyle(.secondary)
                if !overview.acceptsBuilds { Text("no builds").foregroundStyle(Theme.yellow) }
                if !overview.online { Text("offline").foregroundStyle(.tertiary) }
            }
            .font(.callout)
            .padding(.horizontal, 10)
            .padding(.vertical, 6)
            .background(Capsule().fill(selected ? Theme.selection : (hover ? Color.primary.opacity(0.08) : Color.primary.opacity(0.045))))
            .overlay(Capsule().strokeBorder(selected ? Color.accentColor.opacity(0.45) : Color.primary.opacity(0.1), lineWidth: 0.75))
        }
        .buttonStyle(.plain)
        .onHover { hover = $0 }
        .accessibilityAddTraits(selected ? .isSelected : [])
    }
}

struct ReleaseView: View {
    @EnvironmentObject var store: Store
    @State private var devices: Set<String> = []
    @State private var archive = true
    @State private var out = ""

    var body: some View {
        PageScaffold(title: "Release builds", subtitle: "Build for one device per platform, in parallel", symbol: "shippingbox", tint: Theme.yellow) {
            EmptyView()
        } content: {
            ProjectBanner()
            Card {
                SectionHeader(title: "Target Platforms")
                let platforms = Dictionary(grouping: store.overview.filter { $0.acceptsBuilds || $0.isLocal }, by: \.platform)
                VStack(alignment: .leading, spacing: 6) {
                    ForEach(platforms.keys.sorted(), id: \.self) { p in
                        HStack(spacing: 8) {
                            Image(systemName: p.contains("macos") ? "applelogo" : "server.rack")
                                .foregroundStyle(.secondary)
                                .frame(width: 18)
                            Text(p).font(Theme.mono).foregroundStyle(.primary)
                            Text(platforms[p]!.map(\.name).joined(separator: ", "))
                                .font(.callout)
                                .foregroundStyle(.secondary)
                        }
                    }
                }
                Divider()
                Text("Limit to specific devices (optional):").font(.callout).foregroundStyle(.secondary)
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
                HStack(spacing: 8) {
                    PillButton(title: "Build Release", symbol: "shippingbox.fill", prominent: true) {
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
                SectionHeader(title: "Capture")
                HStack(spacing: 16) {
                    DevicePicker(selection: $on, buildDevicesOnly: true)
                    Stepper("Stop after \(seconds) s", value: $seconds, in: 5...600, step: 5)
                        .font(.body.monospacedDigit())
                }
                Field(placeholder: "program arguments (Python/Node: the script)", text: $args, mono: true)
                    .onSubmit { runProfile() }
                HStack(spacing: 8) {
                    PillButton(title: "Profile", symbol: "flame.fill", prominent: true, tint: Theme.red) {
                        runProfile()
                    }
                    PillButton(title: "Open Results Folder", symbol: "folder") {
                        if let d = store.project?.appendingPathComponent(".devcmd/profile") { NSWorkspace.shared.open(d) }
                    }
                }
                Text("Rust, Go and Swift: perf (Linux, flamegraph SVG) or Instruments (macOS, .trace). Python: py-spy flamegraph or cProfile. Node.js: .cpuprofile for Chrome DevTools.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
        }
    }

    private func runProfile() {
        var a = ["profile"] + onArgs(on) + ["--seconds", "\(seconds)"]
        let w = shellWords(args)
        if !w.isEmpty { a += ["--"] + w }
        store.run("profile", a, icon: "flame")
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
                CalloutBanner(
                    symbol: "info.circle",
                    title: "No .devcontainer/devcontainer.json found in this project",
                    detail: "Add a devcontainer configuration to use Dev Container actions here.",
                    tint: Theme.yellow
                )
            }
            Card {
                SectionHeader(title: "Container Lifecycle")
                DevicePicker(selection: $on)
                FlowLayout(spacing: 8) {
                    PillButton(title: "Up", symbol: "play.fill", prominent: true) {
                        store.run("devcontainer up", ["devcontainer", "up"] + onArgs(on), icon: "cube.transparent")
                    }
                    PillButton(title: "Rebuild", symbol: "arrow.triangle.2.circlepath") {
                        store.run("devcontainer up", ["devcontainer", "up", "--rebuild"] + onArgs(on), icon: "cube.transparent")
                    }
                    PillButton(title: "Sync files", symbol: "arrow.up.doc") {
                        store.run("devcontainer sync", ["devcontainer", "sync"] + onArgs(on), icon: "cube.transparent")
                    }
                    PillButton(title: "Shell", symbol: "terminal") {
                        CLI.openInTerminal(["devcontainer", "shell"] + onArgs(on), in: store.project, title: "dev container")
                    }
                    PillButton(title: "Down", symbol: "stop.fill", tint: Theme.red) {
                        store.run("devcontainer down", ["devcontainer", "down"] + onArgs(on), icon: "cube.transparent")
                    }
                }
                Divider()
                HStack(spacing: 8) {
                    Field(placeholder: "command in the container, e.g. cargo test", text: $command, mono: true)
                        .onSubmit { runCommand() }
                    PillButton(title: "Run", symbol: "chevron.right.2", disabled: command.isEmpty) {
                        runCommand()
                    }
                }
            }
        }
    }

    private func runCommand() {
        let w = shellWords(command)
        guard !w.isEmpty else { return }
        store.run("devcontainer", ["devcontainer", "shell"] + onArgs(on) + ["--"] + w, icon: "cube.transparent")
    }
}

struct HandoffView: View {
    @EnvironmentObject var store: Store
    @State private var to = ""
    @State private var env = false

    var body: some View {
        PageScaffold(title: "Handoff", subtitle: "Continue your current work in progress on another device", symbol: "arrow.left.arrow.right", tint: Theme.yellow) {
            EmptyView()
        } content: {
            ProjectBanner()
            Card {
                SectionHeader(title: "Send Work in Progress")
                DevicePicker(selection: $to, label: "to", allowDefault: false)
                Divider()
                ToggleRow(
                    title: "Include .env files",
                    detail: "Ignored .env, .env.*, .envrc secrets – deleted from transfer once picked up",
                    on: $env
                )
                HStack {
                    PillButton(title: "Hand off", symbol: "arrow.right.circle.fill", prominent: true, disabled: to.isEmpty || store.project == nil) {
                        store.run("handoff → \(to)", ["handoff", to] + (env ? ["--env"] : []), icon: "arrow.left.arrow.right", refreshAfter: true)
                    }
                    Spacer()
                }
            }
            let handoffs = store.state?.handoffs ?? []
            TableBox(title: "Waiting Here", symbol: "tray.and.arrow.down", tint: Theme.yellow, count: handoffs.count) {
                if handoffs.isEmpty {
                    TableRow(last: true) {
                        Text("No handoffs waiting. On another device, run devcmd handoff \(store.state?.device.slug ?? "<this device>").")
                            .foregroundStyle(.secondary)
                    }
                } else {
                    TableHeaderRow {
                        Spacer().frame(width: 18)
                        Text("Repository").frame(maxWidth: .infinity, alignment: .leading)
                        Text("From").frame(width: 120, alignment: .leading)
                        Text("Sent").frame(width: 96, alignment: .trailing)
                        Text("Actions").frame(width: 210, alignment: .trailing)
                    }
                    ForEach(Array(handoffs.enumerated()), id: \.element.id) { i, h in
                        TableRow(last: i == handoffs.count - 1) {
                            Image(systemName: "tray.and.arrow.down").foregroundStyle(Theme.yellow).frame(width: 18)
                            CellText(
                                title: h.shortRepo,
                                subtitle: "\(h.branch ?? "detached") · \(plural(h.files, "changed file"))"
                            )
                            .frame(maxWidth: .infinity, alignment: .leading)
                            Text(h.fromName)
                                .font(.callout)
                                .foregroundStyle(.secondary)
                                .frame(width: 120, alignment: .leading)
                            Text(relativeTime(h.time))
                                .font(.subheadline)
                                .foregroundStyle(.secondary)
                                .frame(width: 96, alignment: .trailing)
                            HStack(spacing: 6) {
                                PillButton(title: "Pick up", symbol: "arrow.down.circle") {
                                    store.run("pickup", ["pickup", h.shortRepo], icon: "arrow.down.circle", refreshAfter: true)
                                }
                                PillButton(title: "Clone to…", symbol: "folder") { cloneHandoff(h) }
                            }
                            .controlSize(.small)
                            .frame(width: 210, alignment: .trailing)
                        }
                        .contextMenu {
                            Button("Pick Up in Open Project") {
                                store.run("pickup", ["pickup", h.shortRepo], icon: "arrow.down.circle", refreshAfter: true)
                            }
                            Button("Clone to Folder…") { cloneHandoff(h) }
                        }
                    }
                }
            }
        }
    }

    private func cloneHandoff(_ h: Handoff) {
        if let dir = pickPaths(files: false, multiple: false, prompt: "Clone here").first {
            store.run("pickup", ["pickup", h.shortRepo, "--dir", dir.path], in: dir, icon: "arrow.down.circle", refreshAfter: true)
        }
    }
}
