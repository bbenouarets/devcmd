import SwiftUI
import UniformTypeIdentifiers

struct VaultsView: View {
    @EnvironmentObject var store: Store
    @State private var from = ""

    var body: some View {
        PageScaffold(title: "Vaults", subtitle: "Obsidian vaults and folders kept in sync", symbol: "books.vertical", tint: Theme.green) {
            PillButton(title: "Sync all now", symbol: "arrow.triangle.2.circlepath") { store.run("vault sync", ["vault", "sync"], icon: "books.vertical", refreshAfter: true) }
            PillButton(title: "Add folder…", symbol: "plus", prominent: true) { add() }
        } content: {
            let vaults = store.state?.vaults ?? []
            if vaults.isEmpty {
                EmptyHint(symbol: "books.vertical", title: "No vaults", detail: "Add a folder here; on the other device add the same vault with “Add folder…” and choose this device as the source.")
            }
            ForEach(vaults) { v in
                Card {
                    HStack(spacing: 10) {
                        StatusDot(color: v.lastError != nil ? Theme.red : (v.conflicts.isEmpty ? Theme.green : Theme.yellow))
                        VStack(alignment: .leading, spacing: 2) {
                            Text(v.name).font(.title3.weight(.semibold)).foregroundStyle(Theme.text)
                            Text(v.path).font(.callout).foregroundStyle(Theme.textDim).lineLimit(1).truncationMode(.middle)
                        }
                        Spacer()
                        Text(v.lastError ?? "synced \(relativeTime(v.lastSync))").font(.callout).foregroundStyle(v.lastError == nil ? Theme.textDim : Theme.red).lineLimit(2)
                        PillButton(title: "Sync", symbol: "arrow.triangle.2.circlepath") { store.run("vault sync \(v.name)", ["vault", "sync", v.name], icon: "books.vertical", refreshAfter: true) }
                        PillButton(title: "Finder", symbol: "folder") { NSWorkspace.shared.open(URL(fileURLWithPath: v.path)) }
                        MenuButton {
                            Button("Stop syncing", role: .destructive) {
                                if store.confirm("Stop syncing \(v.name)?", "The folder stays as it is; it is just no longer synced.", button: "Stop syncing") {
                                    Task { await store.quick(["vault", "remove", v.name], success: "\(v.name) is no longer synced") }
                                }
                            }
                        } label: { Image(systemName: "ellipsis.circle").foregroundStyle(Theme.textDim) }
                            
                    }
                    if !v.conflicts.isEmpty {
                        Divider().overlay(Theme.separator)
                        SectionHeader(title: "Conflicts", detail: "\(v.conflicts.count)")
                        ForEach(v.conflicts) { c in
                            HStack(spacing: 8) {
                                Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(Theme.yellow).font(.subheadline)
                                VStack(alignment: .leading, spacing: 1) {
                                    Text(c.path).font(.body.weight(.medium)).foregroundStyle(Theme.text)
                                    Text("\(c.reason) · in the vault: \(c.currentDevice) · set aside: \(c.otherDevice) · \(relativeTime(c.created))").font(.subheadline).foregroundStyle(Theme.textDim)
                                }
                                Spacer()
                                PillButton(title: "Keep current") { resolve(c, "--current") }
                                PillButton(title: "Take other") { resolve(c, "--other") }
                                PillButton(title: "Keep both") { resolve(c, "--both") }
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
                Text("Default device: devcmd finds the device that holds a vault with this folder's name.").font(.subheadline).foregroundStyle(Theme.textFaint)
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
        PageScaffold(title: "Mirrors", subtitle: "backup copies of other devices' repositories", symbol: "externaldrive.badge.timemachine", tint: Theme.green) {
            PillButton(title: "Update now", symbol: "arrow.clockwise") { store.run("mirror update", ["mirror", "update"], icon: "externaldrive") }
        } content: {
            let mirrors = store.state?.mirrors ?? []
            if mirrors.isEmpty {
                EmptyHint(symbol: "externaldrive", title: "No mirrors", detail: "Mirrors keep a copy of another device's repositories here, updated in the background.")
            }
            if !mirrors.isEmpty {
                TableBox(title: "Mirrors", symbol: "externaldrive.fill", tint: Theme.green, count: mirrors.count) {
                    ForEach(Array(mirrors.enumerated()), id: \.element.id) { i, m in
                        TableRow(last: i == mirrors.count - 1) {
                            Image(systemName: "externaldrive").foregroundStyle(Theme.green).frame(width: 18)
                            CellText(title: m.repo ?? "all repositories", subtitle: "of \(m.deviceName)")
                            Spacer()
                            RowAction(symbol: "minus.circle", help: "Remove (the copy stays)") {
                                Task { await store.quick(["mirror", "remove", m.device] + (m.repo.map { [$0] } ?? []), success: "Mirror removed (the copy stays)") }
                            }
                        }
                    }
                }
            }
            Card {
                SectionHeader(title: "Add")
                HStack(spacing: 8) {
                    DevicePicker(selection: $device, label: "device", allowDefault: false)
                    Field(placeholder: "repository (empty: all)", text: $repo, mono: true, width: 240)
                    PillButton(title: "Mirror", symbol: "plus", prominent: true, disabled: device.isEmpty) {
                        store.run("mirror add", ["mirror", "add", device] + (repo.isEmpty ? [] : [repo]), icon: "externaldrive", refreshAfter: true)
                    }
                }
            }
        }
    }
}

struct FilesView: View {
    @EnvironmentObject var store: Store
    @State private var to = ""
    @State private var targeted = false

    var body: some View {
        PageScaffold(title: "Files & Clipboard", subtitle: "like AirDrop, between macOS and Linux", symbol: "doc.on.clipboard", tint: Theme.green) {
            EmptyView()
        } content: {
            Card {
                DevicePicker(selection: $to, label: "to", allowDefault: false)
                VStack(spacing: 8) {
                    Image(systemName: "tray.and.arrow.up").font(.system(size: 30, weight: .light)).foregroundStyle(targeted ? Theme.accent : Theme.textFaint)
                    Text("Drop files or folders here").font(.body.weight(.medium)).foregroundStyle(Theme.text)
                    Text("They land in the other device's Downloads folder; nothing is overwritten.").font(.callout).foregroundStyle(Theme.textDim)
                    PillButton(title: "Choose…", symbol: "folder") { send(pickPaths(prompt: "Send")) }
                }
                .frame(maxWidth: .infinity)
                .padding(.vertical, 28)
                .background(RoundedRectangle(cornerRadius: 12).strokeBorder(style: StrokeStyle(lineWidth: 1.5, dash: [6, 5])).foregroundStyle(targeted ? Theme.accent : Color(nsColor: .separatorColor)))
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
                    PillButton(title: "Send this clipboard", symbol: "arrow.up.doc.on.clipboard", disabled: to.isEmpty) { Task { await store.clipboard(to: to) } }
                    PillButton(title: "Fetch its clipboard", symbol: "arrow.down.doc.on.clipboard", disabled: to.isEmpty) { Task { await store.clipboard(from: to) } }
                }
                ToggleRow(title: "Shared clipboard", detail: "Keep the clipboard in sync with paired devices that do the same (text)", on: Binding(
                    get: { store.state?.clipboardSync ?? false },
                    set: { on in Task { await store.quick(["clip", "--sync", on ? "on" : "off"], success: on ? "Clipboard sync on" : "Clipboard sync off") } }
                ))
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

    var body: some View {
        PageScaffold(title: "Schedules", subtitle: "devcmd commands the background service runs", symbol: "calendar.badge.clock", tint: Theme.magenta) {
            EmptyView()
        } content: {
            let list = store.state?.schedules ?? []
            if list.isEmpty {
                EmptyHint(symbol: "calendar", title: "No scheduled jobs", detail: "Nightly tests on another device, weekly cleanup, mirror updates …")
            }
            ForEach(list) { s in
                Card {
                    HStack(spacing: 10) {
                        Image(systemName: s.lastCode == nil ? "clock" : (s.lastCode == 0 ? "checkmark.circle.fill" : "xmark.circle.fill"))
                            .foregroundStyle(s.lastCode == nil ? Theme.textFaint : (s.lastCode == 0 ? Theme.green : Theme.red))
                        VStack(alignment: .leading, spacing: 2) {
                            Text(s.name).font(.headline).foregroundStyle(Theme.text)
                            Text("devcmd \(s.args.joined(separator: " "))").font(Theme.monoSmall).foregroundStyle(Theme.cyan)
                            Text("every \(s.everyText)\(s.at.map { " at \($0)" } ?? "") · in \(s.dir) · last run \(relativeTime(s.lastRun))").font(.subheadline).foregroundStyle(Theme.textDim).lineLimit(1).truncationMode(.middle)
                        }
                        Spacer()
                        PillButton(title: "Run now", symbol: "play.fill") { store.run("schedule \(s.name)", ["schedule", "run", s.name], icon: "calendar", refreshAfter: true) }
                        PillButton(title: "Last output", symbol: "doc.text") {
                            Task {
                                let d = try? await CLI.output(["schedule", "log", s.name])
                                logText = d.map { String(decoding: $0, as: UTF8.self) } ?? "\(s.name) has not run yet."
                            }
                        }
                        PillButton(title: "Remove", symbol: "trash", tint: Theme.red) {
                            if store.confirm("Remove \(s.name)?", "The job no longer runs.", button: "Remove") {
                                Task { await store.quick(["schedule", "remove", s.name], success: "Removed \(s.name)") }
                            }
                        }
                    }
                }
            }
            Card {
                SectionHeader(title: "New job")
                FormRow(label: "Name") { Field(placeholder: "nightly-tests", text: $name, width: 240) }
                FormRow(label: "devcmd") { Field(placeholder: "test --on all", text: $args, mono: true) }
                FormRow(label: "Every") {
                    Picker("", selection: $every) {
                        ForEach(["30m", "1h", "6h", "12h", "1d", "2d", "1w"], id: \.self) { Text($0).tag($0) }
                    }.labelsHidden().frame(width: 90)
                    Toggle("at", isOn: $useAt).toggleStyle(.checkbox).disabled(!every.hasSuffix("d") && !every.hasSuffix("w"))
                    Field(placeholder: "03:00", text: $at, mono: true, width: 80).disabled(!useAt)
                }
                FormRow(label: "Folder") {
                    Text((dir ?? store.project)?.path ?? "choose a folder").font(.body).foregroundStyle(Theme.textDim).lineLimit(1).truncationMode(.middle)
                    PillButton(title: "Choose…", symbol: "folder") { dir = pickPaths(files: false, multiple: false).first }
                }
                HStack {
                    Spacer().frame(width: 120)
                    PillButton(title: "Add job", symbol: "plus", prominent: true, disabled: name.isEmpty || args.isEmpty || (dir ?? store.project) == nil) {
                        var a = ["schedule", "add", name, "--every", every, "--dir", (dir ?? store.project)!.path]
                        if useAt && (every.hasSuffix("d") || every.hasSuffix("w")) { a += ["--at", at] }
                        a += ["--"] + shellWords(args)
                        Task { await store.quick(a, success: "Scheduled \(name)"); name = "" }
                    }
                }
                if store.state?.device.serviceInstalled == false {
                    Text("Jobs run in the background service, which is not installed: devcmd service install").font(.subheadline).foregroundStyle(Theme.yellow)
                }
            }
        }
        .sheet(isPresented: Binding(get: { logText != nil }, set: { if !$0 { logText = nil } })) {
            VStack(alignment: .leading) {
                ScrollView { Text(logText ?? "").font(Theme.monoSmall).textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading).padding() }
                HStack { Spacer(); Button("Close") { logText = nil }.keyboardShortcut(.defaultAction) }.padding()
            }
            .frame(width: 720, height: 480)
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
        PageScaffold(title: "Cleanup", subtitle: "build output, caches and old workspaces", symbol: "sparkles", tint: Theme.magenta) {
            Toggle("Tool caches", isOn: $caches).toggleStyle(.checkbox).font(.body)
            if scanning { ProgressView().controlSize(.small) }
            PillButton(title: "Scan", symbol: "magnifyingglass") { Task { await load() } }
        } content: {
            if let scan {
                let total = scan.entries.reduce(Int64(0)) { $0 + $1.size }
                let sel = scan.entries.filter { selected.contains($0.id) }
                HStack {
                    Text("\(humanBytes(total)) in \(scan.entries.count) place(s)").font(.headline).foregroundStyle(Theme.text)
                    Text(scan.roots.joined(separator: ", ")).font(.subheadline).foregroundStyle(Theme.textFaint).lineLimit(1).truncationMode(.middle)
                    Spacer()
                    PillButton(title: "Move \(sel.count) to Trash (\(humanBytes(sel.reduce(0) { $0 + $1.size })))", symbol: "trash", prominent: true, tint: Theme.red, disabled: sel.isEmpty) { delete(sel) }
                }
                TableBox(title: "Build output", symbol: "sparkles", tint: Theme.magenta, count: scan.entries.count) {
                    ForEach(Array(scan.entries.enumerated()), id: \.element.id) { i, e in
                        let on = selected.contains(e.id)
                        TableRow(last: i == scan.entries.count - 1) {
                            Toggle("", isOn: Binding(get: { on }, set: { v in if v { selected.insert(e.id) } else { selected.remove(e.id) } }))
                                .toggleStyle(.checkbox).labelsHidden()
                            Text(humanBytes(e.size)).font(.body.monospacedDigit()).frame(width: 80, alignment: .trailing)
                            Chip(text: e.kind, color: Theme.magenta)
                            Text(e.label).lineLimit(1).truncationMode(.middle)
                            Spacer()
                            if let a = e.age { Text("\(a) days").font(.subheadline).foregroundStyle(a > 30 ? AnyShapeStyle(Theme.yellow) : AnyShapeStyle(.secondary)) }
                        }
                    }
                }
            } else if !scanning {
                EmptyHint(symbol: "sparkles", title: "Scan for build output", detail: "target/, node_modules, .venv, build/, DerivedData and tool caches in your project folders.")
            }
            Card {
                SectionHeader(title: "Elsewhere")
                HStack(spacing: 8) {
                    PillButton(title: "My build workspaces on other devices", symbol: "server.rack") {
                        // An empty folder: only the remote workspaces are affected.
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
                ToggleRow(title: "Clean up automatically", detail: "Projects untouched for \(store.state?.clean.olderThanDays ?? 30) days in \((store.state?.clean.paths ?? []).joined(separator: ", ").isEmpty ? "the scanned folders" : (store.state?.clean.paths ?? []).joined(separator: ", "))", on: Binding(
                    get: { store.state?.clean.auto ?? false },
                    set: { on in setAuto(on, caches: on && (store.state?.clean.caches ?? false)) }
                ))
                ToggleRow(title: "Clear tool caches when the disk runs low", detail: "Xcode DerivedData and device support, simulators, npm/yarn/pnpm, pip, Gradle, Maven, Cargo, Homebrew, Docker build cache – below \(store.state?.clean.warnFreeGb ?? 10) GB free", on: Binding(
                    get: { (store.state?.clean.auto ?? false) && (store.state?.clean.caches ?? false) },
                    set: { on in setAuto(on || (store.state?.clean.auto ?? false), caches: on) }
                ))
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
