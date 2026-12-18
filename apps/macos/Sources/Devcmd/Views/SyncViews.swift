import SwiftUI
import UniformTypeIdentifiers

struct VaultsView: View {
    @EnvironmentObject var store: Store
    @State private var from = ""

    var body: some View {
        PageScaffold(title: "Vaults", subtitle: "Obsidian vaults and folders kept in sync", symbol: "books.vertical", tint: Theme.green) {
            PillButton(title: "Sync all now", symbol: "arrow.triangle.2.circlepath") {
                store.run("vault sync", ["vault", "sync"], icon: "books.vertical", refreshAfter: true)
            }
            PillButton(title: "Add folder…", symbol: "plus", prominent: true) { add() }
        } content: {
            let vaults = store.state?.vaults ?? []
            if vaults.isEmpty {
                EmptyHint(
                    symbol: "books.vertical",
                    title: "No vaults yet",
                    detail: "Add a folder here; on the other device add the same vault with “Add folder…” and choose this device as the source."
                ) {
                    PillButton(title: "Add Folder…", symbol: "plus", prominent: true) { add() }
                }
            }
            ForEach(vaults) { v in
                Card {
                    HStack(spacing: 12) {
                        IconWell(
                            symbol: "books.vertical.fill",
                            tint: v.lastError != nil ? Theme.red : (v.conflicts.isEmpty ? Theme.green : Theme.yellow),
                            size: 34
                        )
                        VStack(alignment: .leading, spacing: 2) {
                            HStack(spacing: 6) {
                                Text(v.name).font(.headline).foregroundStyle(.primary)
                                if !v.conflicts.isEmpty {
                                    Chip(text: plural(v.conflicts.count, "conflict"), color: Theme.yellow, symbol: "exclamationmark.triangle")
                                }
                            }
                            Text(v.path)
                                .font(.callout)
                                .foregroundStyle(.secondary)
                                .lineLimit(1)
                                .truncationMode(.middle)
                                .help(v.path)
                        }
                        Spacer(minLength: 12)
                        Text(v.lastError ?? "Synced \(relativeTime(v.lastSync))")
                            .font(.callout)
                            .foregroundStyle(v.lastError == nil ? AnyShapeStyle(.secondary) : AnyShapeStyle(Theme.red))
                            .lineLimit(2)
                        PillButton(title: "Sync", symbol: "arrow.triangle.2.circlepath") {
                            store.run("vault sync \(v.name)", ["vault", "sync", v.name], icon: "books.vertical", refreshAfter: true)
                        }
                        .controlSize(.small)
                        RowAction(symbol: "folder", help: "Open in Finder") {
                            NSWorkspace.shared.open(URL(fileURLWithPath: v.path))
                        }
                        MenuButton(help: "More vault actions") {
                            Button("Open in Finder") { NSWorkspace.shared.open(URL(fileURLWithPath: v.path)) }
                            Button("Copy Folder Path") {
                                NSPasteboard.general.clearContents()
                                NSPasteboard.general.setString(v.path, forType: .string)
                            }
                            Divider()
                            Button("Stop syncing", role: .destructive) {
                                if store.confirm("Stop syncing \(v.name)?", "The folder stays as it is; it is just no longer synced.", button: "Stop syncing") {
                                    Task { await store.quick(["vault", "remove", v.name], success: "\(v.name) is no longer synced") }
                                }
                            }
                        } label: {
                            Image(systemName: "ellipsis.circle").foregroundStyle(.secondary)
                        }
                    }
                    if !v.conflicts.isEmpty {
                        Divider()
                        SectionHeader(title: "Conflicts", detail: plural(v.conflicts.count, "file"))
                        VStack(spacing: 8) {
                            ForEach(v.conflicts) { c in
                                HStack(spacing: 10) {
                                    Image(systemName: "exclamationmark.triangle.fill")
                                        .foregroundStyle(Theme.yellow)
                                        .font(.subheadline)
                                    VStack(alignment: .leading, spacing: 2) {
                                        Text(c.path).font(.body.weight(.medium)).foregroundStyle(.primary)
                                        Text("\(c.reason) · in vault: \(c.currentDevice) · set aside: \(c.otherDevice) · \(relativeTime(c.created))")
                                            .font(.caption)
                                            .foregroundStyle(.secondary)
                                    }
                                    Spacer(minLength: 8)
                                    HStack(spacing: 6) {
                                        PillButton(title: "Keep current") { resolve(c, "--current") }
                                        PillButton(title: "Take other") { resolve(c, "--other") }
                                        PillButton(title: "Keep both") { resolve(c, "--both") }
                                    }
                                    .controlSize(.small)
                                }
                                .padding(10)
                                .background(RoundedRectangle(cornerRadius: 8, style: .continuous).fill(Color.orange.opacity(0.08)))
                                .overlay(RoundedRectangle(cornerRadius: 8, style: .continuous).strokeBorder(Color.orange.opacity(0.2), lineWidth: 0.5))
                            }
                        }
                    }
                }
            }
            Card {
                SectionHeader(title: "Add a vault from another device")
                HStack(spacing: 8) {
                    DevicePicker(selection: $from, label: "from", allowDefault: true)
                    PillButton(title: "Choose target folder…", symbol: "folder.badge.plus") { add(from: from) }
                }
                Text("Default device: devcmd finds the device that holds a vault with this folder's name.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
        }
    }

    private func resolve(_ c: Conflict, _ how: String) {
        Task { await store.quick(["vault", "resolve", c.id, how], success: "Resolved \(c.path)") }
    }

    private func add(from: String = "") {
        guard let dir = pickPaths(files: false, multiple: false, prompt: "Sync this folder").first else { return }
        store.run("vault add", ["vault", "add", dir.path] + (from.isEmpty ? [] : ["--from", from]), icon: "books.vertical", refreshAfter: true)
    }
}

struct MirrorsView: View {
    @EnvironmentObject var store: Store
    @State private var device = ""
    @State private var repo = ""

    var body: some View {
        PageScaffold(title: "Mirrors", subtitle: "Backup copies of other devices' repositories", symbol: "externaldrive.badge.timemachine", tint: Theme.green) {
            PillButton(title: "Update now", symbol: "arrow.clockwise") {
                store.run("mirror update", ["mirror", "update"], icon: "externaldrive")
            }
        } content: {
            let mirrors = store.state?.mirrors ?? []
            if mirrors.isEmpty {
                EmptyHint(symbol: "externaldrive", title: "No mirrors", detail: "Mirrors keep a copy of another device's repositories here, updated in the background.")
            } else {
                TableBox(title: "Mirrors", symbol: "externaldrive.fill", tint: Theme.green, count: mirrors.count) {
                    TableHeaderRow {
                        Spacer().frame(width: 18)
                        Text("Repository").frame(maxWidth: .infinity, alignment: .leading)
                        Text("Source Device").frame(width: 160, alignment: .leading)
                        Spacer().frame(width: 24)
                    }
                    ForEach(Array(mirrors.enumerated()), id: \.element.id) { i, m in
                        TableRow(last: i == mirrors.count - 1) {
                            Image(systemName: "externaldrive").foregroundStyle(Theme.green).frame(width: 18)
                            Text(m.repo ?? "All repositories")
                                .font(.body.weight(.medium))
                                .frame(maxWidth: .infinity, alignment: .leading)
                            Text(m.deviceName)
                                .font(.callout)
                                .foregroundStyle(.secondary)
                                .frame(width: 160, alignment: .leading)
                            RowAction(symbol: "minus.circle", help: "Remove mirror (the local copy stays)", role: .destructive) {
                                removeMirror(m)
                            }
                        }
                        .contextMenu {
                            Button("Update Mirrors Now") {
                                store.run("mirror update", ["mirror", "update"], icon: "externaldrive")
                            }
                            Divider()
                            Button("Remove Mirror", role: .destructive) { removeMirror(m) }
                        }
                    }
                }
            }
            Card {
                SectionHeader(title: "Add Mirror")
                HStack(spacing: 8) {
                    DevicePicker(selection: $device, label: "device", allowDefault: false)
                    Field(placeholder: "repository (empty: all)", text: $repo, mono: true, width: 240)
                        .onSubmit { addMirror() }
                    PillButton(title: "Mirror", symbol: "plus", prominent: true, disabled: device.isEmpty) {
                        addMirror()
                    }
                }
            }
        }
    }

    private func addMirror() {
        guard !device.isEmpty else { return }
        store.run("mirror add", ["mirror", "add", device] + (repo.isEmpty ? [] : [repo]), icon: "externaldrive", refreshAfter: true)
    }

    private func removeMirror(_ m: Mirror) {
        Task { await store.quick(["mirror", "remove", m.device] + (m.repo.map { [$0] } ?? []), success: "Mirror removed (the copy stays)") }
    }
}

struct FilesView: View {
    @EnvironmentObject var store: Store
    @State private var to = ""
    @State private var targeted = false

    var body: some View {
        PageScaffold(title: "Files & Clipboard", subtitle: "Like AirDrop, between macOS and Linux", symbol: "doc.on.clipboard", tint: Theme.green) {
            EmptyView()
        } content: {
            Card {
                HStack {
                    SectionHeader(title: "Send Files")
                    DevicePicker(selection: $to, label: "to", allowDefault: false)
                }
                VStack(spacing: 8) {
                    Image(systemName: targeted ? "arrow.down.doc.fill" : "tray.and.arrow.up")
                        .font(.system(size: 30, weight: .light))
                        .foregroundStyle(targeted ? Color.accentColor : .secondary)
                    Text(targeted ? "Release to send" : "Drop files or folders here")
                        .font(.body.weight(.medium))
                        .foregroundStyle(.primary)
                    Text("Files land in the other device's Downloads folder; existing files are never overwritten.")
                        .font(.callout)
                        .foregroundStyle(.secondary)
                    PillButton(title: "Choose Files…", symbol: "folder") { send(pickPaths(prompt: "Send")) }
                        .padding(.top, 2)
                }
                .frame(maxWidth: .infinity)
                .padding(.vertical, 30)
                .background(
                    RoundedRectangle(cornerRadius: 10, style: .continuous)
                        .fill(targeted ? Color.accentColor.opacity(0.08) : Color.primary.opacity(0.02))
                )
                .overlay(
                    RoundedRectangle(cornerRadius: 10, style: .continuous)
                        .strokeBorder(style: StrokeStyle(lineWidth: 1.5, dash: [6, 5]))
                        .foregroundStyle(targeted ? Color.accentColor : Color(nsColor: .separatorColor))
                )
                .animation(.easeOut(duration: 0.15), value: targeted)
                .onDrop(of: [.fileURL], isTargeted: $targeted) { providers in
                    Task {
                        var urls: [URL] = []
                        for p in providers {
                            if let url = try? await p.loadItem(forTypeIdentifier: UTType.fileURL.identifier) as? Data,
                               let u = URL(dataRepresentation: url, relativeTo: nil) { urls.append(u) }
                        }
                        await MainActor.run { send(urls) }
                    }
                    return true
                }
            }
            Card {
                SectionHeader(title: "Clipboard")
                HStack(spacing: 8) {
                    PillButton(title: "Send this clipboard", symbol: "arrow.up.doc.on.clipboard", disabled: to.isEmpty) {
                        Task { await store.clipboard(to: to) }
                    }
                    PillButton(title: "Fetch its clipboard", symbol: "arrow.down.doc.on.clipboard", disabled: to.isEmpty) {
                        Task { await store.clipboard(from: to) }
                    }
                    if to.isEmpty {
                        Text("Select a destination device above.")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                }
                Divider()
                ToggleRow(
                    title: "Shared clipboard",
                    detail: "Keep the text clipboard in sync with paired devices that also enable this option",
                    on: Binding(
                        get: { store.state?.clipboardSync ?? false },
                        set: { on in Task { await store.quick(["clip", "--sync", on ? "on" : "off"], success: on ? "Clipboard sync on" : "Clipboard sync off") } }
                    )
                )
            }
        }
    }

    private func send(_ urls: [URL]) {
        guard !urls.isEmpty else { return }
        guard !to.isEmpty else { store.show("Choose a device first", error: true); return }
        store.run("send → \(to)", ["send"] + urls.map(\.path) + ["--to", to], icon: "paperplane")
    }
}

struct SchedulesView: View {
    @EnvironmentObject var store: Store
    @State private var name = ""
    @State private var every = "1d"
    @State private var at = "03:00"
    @State private var useAt = true
    @State private var args = "test --on all"
    @State private var dir: URL?
    @State private var logText: String?
    @State private var logTitle = "Last Output"

    var body: some View {
        PageScaffold(title: "Schedules", subtitle: "devcmd commands run automatically by the background service", symbol: "calendar.badge.clock", tint: Theme.magenta) {
            EmptyView()
        } content: {
            if store.state?.device.serviceInstalled == false {
                CalloutBanner(
                    symbol: "exclamationmark.triangle.fill",
                    title: "Background service is not installed",
                    detail: "Scheduled jobs run in the background service. Install it here or in Settings › Background Service.",
                    tint: Theme.yellow
                ) {
                    PillButton(title: "Install Service", symbol: "play.circle") {
                        store.run("service install", ["service", "install"], refreshAfter: true)
                    }
                    .controlSize(.small)
                }
            }
            let list = store.state?.schedules ?? []
            if list.isEmpty {
                EmptyHint(symbol: "calendar", title: "No scheduled jobs", detail: "Nightly tests on another device, weekly cleanup, mirror updates…")
            } else {
                TableBox(title: "Scheduled Jobs", symbol: "calendar.badge.clock", tint: Theme.magenta, count: list.count) {
                    TableHeaderRow {
                        Spacer().frame(width: 18)
                        Text("Job").frame(maxWidth: .infinity, alignment: .leading)
                        Text("Schedule").frame(width: 110, alignment: .leading)
                        Text("Last Run").frame(width: 100, alignment: .trailing)
                        Text("Actions").frame(width: 80, alignment: .trailing)
                    }
                    ForEach(Array(list.enumerated()), id: \.element.id) { i, s in
                        TableRow(last: i == list.count - 1) {
                            Image(systemName: s.lastCode == nil ? "clock" : (s.lastCode == 0 ? "checkmark.circle.fill" : "xmark.circle.fill"))
                                .foregroundStyle(s.lastCode == nil ? .secondary : (s.lastCode == 0 ? Theme.green : Theme.red))
                                .frame(width: 18)
                                .help(s.lastCode == nil ? "Never run" : (s.lastCode == 0 ? "Last run succeeded" : "Exited with code \(s.lastCode!)"))
                            VStack(alignment: .leading, spacing: 2) {
                                Text(s.name).font(.body.weight(.medium)).foregroundStyle(.primary)
                                HStack(spacing: 6) {
                                    Text("devcmd \(s.args.joined(separator: " "))")
                                        .font(Theme.monoSmall)
                                        .foregroundStyle(Theme.cyan)
                                        .lineLimit(1)
                                    Text("·").foregroundStyle(.tertiary)
                                    Text(s.dir)
                                        .font(.caption)
                                        .foregroundStyle(.secondary)
                                        .lineLimit(1)
                                        .truncationMode(.middle)
                                }
                            }
                            .frame(maxWidth: .infinity, alignment: .leading)
                            Text("every \(s.everyText)\(s.at.map { " at \($0)" } ?? "")")
                                .font(.callout)
                                .foregroundStyle(.secondary)
                                .frame(width: 110, alignment: .leading)
                            Text(relativeTime(s.lastRun))
                                .font(.subheadline)
                                .foregroundStyle(.secondary)
                                .frame(width: 100, alignment: .trailing)
                            HStack(spacing: 4) {
                                RowAction(symbol: "play.fill", help: "Run now") {
                                    store.run("schedule \(s.name)", ["schedule", "run", s.name], icon: "calendar", refreshAfter: true)
                                }
                                RowAction(symbol: "doc.text", help: "View last output") {
                                    showLog(s)
                                }
                                RowAction(symbol: "trash", help: "Remove job", role: .destructive) {
                                    removeSchedule(s)
                                }
                            }
                            .frame(width: 80, alignment: .trailing)
                        }
                        .contextMenu {
                            Button("Run Now") {
                                store.run("schedule \(s.name)", ["schedule", "run", s.name], icon: "calendar", refreshAfter: true)
                            }
                            Button("View Last Output") { showLog(s) }
                            Button("Copy Command") {
                                NSPasteboard.general.clearContents()
                                NSPasteboard.general.setString("devcmd " + s.args.joined(separator: " "), forType: .string)
                            }
                            Divider()
                            Button("Remove Job", role: .destructive) { removeSchedule(s) }
                        }
                    }
                }
            }
            Card {
                SectionHeader(title: "New Job")
                FormRow(label: "Name") {
                    Field(placeholder: "nightly-tests", text: $name, width: 240)
                        .onSubmit { addJob() }
                }
                FormRow(label: "Command") {
                    HStack(spacing: 6) {
                        Text("devcmd").font(Theme.mono).foregroundStyle(.secondary)
                        Field(placeholder: "test --on all", text: $args, mono: true)
                            .onSubmit { addJob() }
                    }
                }
                FormRow(label: "Every") {
                    HStack(spacing: 10) {
                        Picker("Interval", selection: $every) {
                            ForEach(["30m", "1h", "6h", "12h", "1d", "2d", "1w"], id: \.self) { Text($0).tag($0) }
                        }
                        .labelsHidden()
                        .frame(width: 90)
                        Toggle("at", isOn: $useAt)
                            .toggleStyle(.checkbox)
                            .disabled(!every.hasSuffix("d") && !every.hasSuffix("w"))
                        Field(placeholder: "03:00", text: $at, mono: true, width: 80)
                            .disabled(!useAt || (!every.hasSuffix("d") && !every.hasSuffix("w")))
                    }
                }
                FormRow(label: "Folder") {
                    HStack(spacing: 8) {
                        Text((dir ?? store.project)?.path ?? "Choose a folder…")
                            .font(.callout)
                            .foregroundStyle(.secondary)
                            .lineLimit(1)
                            .truncationMode(.middle)
                        PillButton(title: "Choose…", symbol: "folder") {
                            dir = pickPaths(files: false, multiple: false).first
                        }
                        .controlSize(.small)
                    }
                }
                HStack {
                    Spacer().frame(width: 128)
                    PillButton(title: "Add Job", symbol: "plus", prominent: true, disabled: !canAddJob) {
                        addJob()
                    }
                }
            }
        }
        .sheet(isPresented: Binding(get: { logText != nil }, set: { if !$0 { logText = nil } })) {
            VStack(spacing: 0) {
                HStack {
                    Text(logTitle).font(.headline)
                    Spacer()
                    CopyButton(text: logText ?? "", help: "Copy output")
                }
                .padding(.horizontal, 16)
                .padding(.vertical, 12)
                .background(.bar)
                Divider()
                ScrollView {
                    Text(logText ?? "")
                        .font(Theme.monoSmall)
                        .textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(16)
                }
                .background(Theme.editorBackground)
                Divider()
                HStack {
                    Spacer()
                    Button("Close") { logText = nil }
                        .keyboardShortcut(.cancelAction)
                }
                .padding(.horizontal, 16)
                .padding(.vertical, 10)
            }
            .frame(width: 720, height: 480)
        }
    }

    private var canAddJob: Bool {
        !name.isEmpty && !args.isEmpty && (dir ?? store.project) != nil
    }

    private func addJob() {
        guard canAddJob, let targetDir = dir ?? store.project else { return }
        var a = ["schedule", "add", name, "--every", every, "--dir", targetDir.path]
        if useAt && (every.hasSuffix("d") || every.hasSuffix("w")) { a += ["--at", at] }
        a += ["--"] + shellWords(args)
        let jobName = name
        Task { await store.quick(a, success: "Scheduled \(jobName)"); name = "" }
    }

    private func showLog(_ s: Schedule) {
        logTitle = "Last Output · \(s.name)"
        Task {
            let d = try? await CLI.output(["schedule", "log", s.name])
            logText = d.map { String(decoding: $0, as: UTF8.self) } ?? "\(s.name) has not run yet."
        }
    }

    private func removeSchedule(_ s: Schedule) {
        if store.confirm("Remove \(s.name)?", "The job no longer runs.", button: "Remove") {
            Task { await store.quick(["schedule", "remove", s.name], success: "Removed \(s.name)") }
        }
    }
}

struct CleanView: View {
    @EnvironmentObject var store: Store
    @State private var scan: CleanScan?
    @State private var scanning = false
    @State private var caches = false
    @State private var selected: Set<String> = []
    @State private var olderThan = 30

    var body: some View {
        PageScaffold(title: "Cleanup", subtitle: "Build output, caches and old workspaces", symbol: "sparkles", tint: Theme.magenta) {
            Toggle("Include tool caches", isOn: $caches)
                .toggleStyle(.checkbox)
                .font(.callout)
            if scanning { ProgressView().controlSize(.small) }
            PillButton(title: "Scan", symbol: "magnifyingglass", disabled: scanning) { Task { await load() } }
        } content: {
            if let scan {
                let total = scan.entries.reduce(Int64(0)) { $0 + $1.size }
                let sel = scan.entries.filter { selected.contains($0.id) }
                let selBytes = sel.reduce(Int64(0)) { $0 + $1.size }
                TableBox(
                    title: "Build output",
                    symbol: "sparkles",
                    tint: Theme.magenta,
                    detail: "\(humanBytes(total)) in \(plural(scan.entries.count, "place")) · \(scan.roots.joined(separator: ", "))",
                    count: scan.entries.count
                ) {
                    if !scan.entries.isEmpty {
                        Button("Select >30d") {
                            selected = Set(scan.entries.filter { ($0.age ?? 0) > 30 }.map(\.id))
                        }
                        .buttonStyle(.bordered)
                        Button(selected.count == scan.entries.count ? "None" : "All") {
                            if selected.count == scan.entries.count {
                                selected = []
                            } else {
                                selected = Set(scan.entries.map(\.id))
                            }
                        }
                        .buttonStyle(.bordered)
                    }
                    PillButton(
                        title: sel.isEmpty ? "Move to Trash" : "Trash \(sel.count) (\(humanBytes(selBytes)))",
                        symbol: "trash",
                        prominent: true,
                        tint: Theme.red,
                        disabled: sel.isEmpty
                    ) {
                        delete(sel)
                    }
                } content: {
                    if scan.entries.isEmpty {
                        TableRow(last: true) {
                            Text("Nothing to clean in the scanned folders.").foregroundStyle(.secondary)
                        }
                    } else {
                        TableHeaderRow {
                            Spacer().frame(width: 18)
                            Text("Size").frame(width: 78, alignment: .trailing)
                            Text("Kind").frame(width: 96, alignment: .leading)
                            Text("Location").frame(maxWidth: .infinity, alignment: .leading)
                            Text("Age").frame(width: 72, alignment: .trailing)
                            Spacer().frame(width: 24)
                        }
                        ForEach(Array(scan.entries.enumerated()), id: \.element.id) { i, e in
                            let on = selected.contains(e.id)
                            TableRow(last: i == scan.entries.count - 1, compact: true) {
                                Toggle(e.label, isOn: Binding(
                                    get: { on },
                                    set: { v in if v { selected.insert(e.id) } else { selected.remove(e.id) } }
                                ))
                                .toggleStyle(.checkbox)
                                .labelsHidden()
                                .frame(width: 18)
                                Text(humanBytes(e.size))
                                    .font(.callout.monospacedDigit())
                                    .frame(width: 78, alignment: .trailing)
                                Chip(text: e.kind, color: Theme.magenta)
                                    .frame(width: 96, alignment: .leading)
                                Text(e.label)
                                    .font(.callout)
                                    .lineLimit(1)
                                    .truncationMode(.middle)
                                    .help(e.path ?? e.label)
                                    .frame(maxWidth: .infinity, alignment: .leading)
                                Group {
                                    if let a = e.age {
                                        Text(plural(a, "day"))
                                            .font(.callout.monospacedDigit())
                                            .foregroundStyle(a > 30 ? AnyShapeStyle(Theme.yellow) : AnyShapeStyle(.secondary))
                                    } else {
                                        Text("–")
                                            .font(.callout)
                                            .foregroundStyle(.tertiary)
                                    }
                                }
                                .frame(width: 72, alignment: .trailing)
                                if let p = e.path {
                                    RowAction(symbol: "folder", help: "Show in Finder") {
                                        NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: p)])
                                    }
                                } else {
                                    RowActionPlaceholder()
                                }
                            }
                            .contextMenu {
                                Button(on ? "Deselect" : "Select") {
                                    if on { selected.remove(e.id) } else { selected.insert(e.id) }
                                }
                                if let p = e.path {
                                    Divider()
                                    Button("Show in Finder") {
                                        NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: p)])
                                    }
                                    Button("Copy Path") {
                                        NSPasteboard.general.clearContents()
                                        NSPasteboard.general.setString(p, forType: .string)
                                    }
                                }
                            }
                        }
                    }
                }
            } else if scanning {
                LoadingHint(
                    title: "Scanning for build output…",
                    detail: "Checking target/, node_modules, .venv, build/, DerivedData and tool caches."
                )
            } else {
                EmptyHint(
                    symbol: "sparkles",
                    title: "Scan for build output",
                    detail: "target/, node_modules, .venv, build/, DerivedData and tool caches in your project folders."
                ) {
                    PillButton(title: "Scan Now", symbol: "magnifyingglass", prominent: true) { Task { await load() } }
                }
            }
            Card {
                SectionHeader(title: "Remote Workspaces & Automatic Cleanup")
                FlowLayout(spacing: 8) {
                    PillButton(title: "My build workspaces on other devices", symbol: "server.rack") {
                        let empty = FileManager.default.temporaryDirectory.appendingPathComponent("devcmd-empty")
                        try? FileManager.default.createDirectory(at: empty, withIntermediateDirectories: true)
                        store.run("clean --remote", ["clean", empty.path, "--remote", "-y"], icon: "sparkles")
                    }
                    PillButton(title: "Other devices' workspaces here", symbol: "internaldrive") {
                        if store.confirm("Delete the build workspaces here?", "Other devices' remote builds start from scratch next time.", button: "Delete") {
                            store.run("builder clean", ["builder", "clean"], icon: "sparkles")
                        }
                    }
                }
                Divider()
                ToggleRow(
                    title: "Clean up automatically",
                    detail: "Projects untouched for \(store.state?.clean.olderThanDays ?? 30) days in \((store.state?.clean.paths ?? []).joined(separator: ", ").isEmpty ? "the scanned folders" : (store.state?.clean.paths ?? []).joined(separator: ", "))",
                    on: Binding(
                        get: { store.state?.clean.auto ?? false },
                        set: { on in setAuto(on, caches: on && (store.state?.clean.caches ?? false)) }
                    )
                )
                Divider()
                ToggleRow(
                    title: "Clear tool caches when the disk runs low",
                    detail: "Xcode DerivedData and device support, simulators, npm/yarn/pnpm, pip, Gradle, Maven, Cargo, Homebrew, Docker build cache – below \(store.state?.clean.warnFreeGb ?? 10) GB free",
                    on: Binding(
                        get: { (store.state?.clean.auto ?? false) && (store.state?.clean.caches ?? false) },
                        set: { on in setAuto(on || (store.state?.clean.auto ?? false), caches: on) }
                    )
                )
            }
        }
    }

    /// `clean --auto on|off [folder] [--caches]`; the CLI keeps folders it already knows.
    private func setAuto(_ on: Bool, caches: Bool) {
        var args = ["clean", "--auto", on ? "on" : "off"]
        if on, store.state?.clean.paths.isEmpty != false, let root = scan?.roots.first { args.append(root) }
        if on && caches { args.append("--caches") }
        Task { await store.quick(args, success: on ? "Automatic cleanup on" : "Automatic cleanup off") }
    }

    private func load() async {
        scanning = true
        defer { scanning = false }
        scan = try? await CLI.query("clean", extra: caches ? ["--caches"] : [])
        selected = []
    }

    private func delete(_ entries: [CleanEntry]) {
        Task {
            var freed: Int64 = 0
            for e in entries {
                if let p = e.path {
                    do {
                        try FileManager.default.trashItem(at: URL(fileURLWithPath: p), resultingItemURL: nil)
                        freed += e.size
                    } catch { store.show("\(e.label): \(error.localizedDescription)", error: true) }
                } else if let cmd = e.command, let prog = cmd.first {
                    store.runTool("clean \(e.label)", prog, Array(cmd.dropFirst()), icon: "sparkles")
                }
            }
            if freed > 0 { store.show("Moved \(humanBytes(freed)) to the Trash") }
            await load()
        }
    }
}
