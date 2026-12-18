import SwiftUI

struct DeviceView: View {
    @EnvironmentObject var store: Store
    let slug: String
    @State private var repos: [Repo] = []
    @State private var reposError: String?
    @State private var loadingRepos = false
    @State private var tmuxSession = ""

    private var isLocal: Bool { slug == "local" }
    private var peer: Peer? { store.peer(slug) }
    private var o: Overview? { store.overview(for: isLocal ? nil : slug) }

    var body: some View {
        PageScaffold(title: Page.device(slug).title(store), subtitle: o?.platform, symbol: isLocal ? "laptopcomputer" : "desktopcomputer", tint: Theme.blue) {
            if !isLocal {
                PillButton(title: "Shell", symbol: "terminal") {
                    CLI.openInTerminal(["shell", "--on", slug], title: "shell · \(peer?.name ?? slug)")
                }
                if !(o?.online ?? false) {
                    PillButton(title: "Wake", symbol: "power") {
                        store.run("wake", ["wake", slug], icon: "power", refreshAfter: true)
                    }
                }
            }
        } content: {
            if let o { DeviceCard(o: o, showOpenButton: false) }
            if isLocal { localInfo } else { peerInfo }
            ProcessesSection(slug: slug)
            reposSection
        }
        .task(id: "\(slug)#\(store.reloadToken)") { await loadRepos() }
    }

    @ViewBuilder private var localInfo: some View {
        if let d = store.state?.device {
            Card {
                SectionHeader(title: "Device Information")
                VStack(spacing: 8) {
                    FormRow(label: "Platform") {
                        Text(d.platform).font(Theme.mono).foregroundStyle(.primary)
                    }
                    Divider()
                    FormRow(label: "Toolchains") {
                        if d.tools.isEmpty {
                            Text("None detected").font(.callout).foregroundStyle(.secondary)
                        } else {
                            FlowChips(items: d.tools.map { ($0, Theme.yellow) })
                        }
                    }
                    Divider()
                    FormRow(label: "Port") {
                        Text(verbatim: String(d.port)).font(Theme.mono).foregroundStyle(.primary)
                    }
                    Divider()
                    FormRow(label: "Certificate") {
                        HStack(spacing: 6) {
                            Text(d.shortFingerprint).font(Theme.mono).foregroundStyle(.primary).textSelection(.enabled)
                            CopyButton(text: d.fingerprint, help: "Copy full certificate fingerprint")
                        }
                    }
                    Divider()
                    FormRow(label: "Service") { ServiceStatus(device: d) }
                }
            }
        }
    }

    @ViewBuilder private var peerInfo: some View {
        if let p = peer {
            Card {
                SectionHeader(title: "Connection")
                VStack(spacing: 8) {
                    FormRow(label: "Address") {
                        HStack(spacing: 6) {
                            Text(p.addr.isEmpty ? "Unknown" : p.addr)
                                .font(Theme.mono)
                                .foregroundStyle(p.addr.isEmpty ? .secondary : .primary)
                                .textSelection(.enabled)
                            if !p.addr.isEmpty {
                                CopyButton(text: p.addr, help: "Copy address")
                            }
                        }
                    }
                    if let extra = p.extra, !extra.isEmpty {
                        Divider()
                        FormRow(label: "Also tried") {
                            Text(extra.joined(separator: ", ")).font(Theme.mono).foregroundStyle(.secondary).textSelection(.enabled)
                        }
                    }
                    Divider()
                    FormRow(label: "Certificate") {
                        if p.encrypted {
                            HStack(spacing: 6) {
                                Text(p.shortFingerprint).font(Theme.mono).foregroundStyle(.primary).textSelection(.enabled)
                                CopyButton(text: p.shortFingerprint, help: "Copy fingerprint")
                            }
                        } else {
                            Chip(text: "Paired before encryption – pair again", color: Theme.yellow, symbol: "exclamationmark.triangle")
                        }
                    }
                    if let mac = p.mac, !mac.isEmpty {
                        Divider()
                        FormRow(label: "Wake-on-LAN") {
                            HStack(spacing: 6) {
                                Text(mac).font(Theme.mono).foregroundStyle(.secondary).textSelection(.enabled)
                                CopyButton(text: mac, help: "Copy MAC address")
                            }
                        }
                    }
                }
            }
            Card {
                SectionHeader(title: "Actions")
                FlowLayout(spacing: 8) {
                    PillButton(title: "Send files…", symbol: "paperplane") {
                        let paths = pickPaths(prompt: "Send")
                        if !paths.isEmpty { store.run("send → \(p.name)", ["send"] + paths.map(\.path) + ["--to", p.slug], icon: "paperplane") }
                    }
                    PillButton(title: "Clipboard →", symbol: "doc.on.clipboard") {
                        Task { await store.clipboard(to: p.slug) }
                    }
                    PillButton(title: "← Clipboard", symbol: "doc.on.clipboard.fill") {
                        Task { await store.clipboard(from: p.slug) }
                    }
                    PillButton(title: "Logs", symbol: "text.alignleft") { store.open(.logs) }
                    PillButton(title: "Ports", symbol: "dot.radiowaves.left.and.right") { store.open(.ports) }
                }
                Divider()
                HStack(spacing: 8) {
                    Field(placeholder: "tmux session (default: the only one)", text: $tmuxSession, width: 280)
                        .onSubmit { handoverTmux(p) }
                    PillButton(title: "Hand over tmux session", symbol: "rectangle.on.rectangle") {
                        handoverTmux(p)
                    }
                }
                Divider()
                HStack(spacing: 8) {
                    PillButton(title: "Unpair", symbol: "link.badge.plus", tint: Theme.red) {
                        if store.confirm("Unpair \(p.name)?", "Both devices forget each other. Remotes to it stop working until you pair again.", button: "Unpair") {
                            Task { await store.quick(["unpair", p.slug], success: "\(p.name) is no longer paired") }
                        }
                    }
                    PillButton(title: "Revoke (lost device)…", symbol: "xmark.shield", tint: Theme.red) {
                        if store.confirm("Lock out \(p.name) everywhere?", "Use this for a lost or stolen device: it is removed here and on every other paired device, and its tokens stop working.", button: "Revoke") {
                            store.run("revoke \(p.name)", ["revoke", p.slug], icon: "xmark.shield", refreshAfter: true)
                        }
                    }
                    Spacer()
                }
            }
        } else {
            EmptyHint(symbol: "questionmark.circle", title: "Not paired", detail: slug)
        }
    }

    private func handoverTmux(_ p: Peer) {
        var args = ["session", "--to", p.slug, "--no-attach"]
        if !tmuxSession.isEmpty { args += ["--session", tmuxSession] }
        store.run("session → \(p.name)", args, icon: "rectangle.on.rectangle")
    }

    private var reposSection: some View {
        TableBox(title: "Repositories", symbol: "shippingbox", tint: Theme.yellow, detail: loadingRepos ? "Loading…" : nil, count: repos.count) {
            if !isLocal {
                PillButton(title: "Mirror all", symbol: "externaldrive.badge.plus") {
                    store.run("mirror add", ["mirror", "add", slug], refreshAfter: true)
                }
            }
        } content: {
            if let reposError {
                TableRow(last: true) {
                    Label(reposError, systemImage: "exclamationmark.triangle.fill").foregroundStyle(Theme.yellow)
                }
            } else if loadingRepos && repos.isEmpty {
                TableRow(last: true) {
                    ProgressView().controlSize(.small)
                    Text("Loading repositories…").foregroundStyle(.secondary)
                }
            } else if repos.isEmpty {
                TableRow(last: true) {
                    Text(isLocal ? "No repositories shared yet – run devcmd share in a project to publish it." : "No repositories on this device.")
                        .foregroundStyle(.secondary)
                }
            } else {
                TableHeaderRow {
                    Spacer().frame(width: 18)
                    Text("Repository").frame(maxWidth: .infinity, alignment: .leading)
                    Text("Branch").frame(width: 110, alignment: .trailing)
                    Text("Activity").frame(width: 100, alignment: .trailing)
                    if !isLocal {
                        Text("Actions").frame(width: 60, alignment: .trailing)
                    }
                }
                ForEach(Array(repos.enumerated()), id: \.element.id) { i, r in
                    TableRow(last: i == repos.count - 1) {
                        Image(systemName: r.name.hasPrefix("vaults/") ? "books.vertical" : "shippingbox")
                            .foregroundStyle(Theme.yellow)
                            .frame(width: 18)
                        CellText(title: r.shortName, subtitle: r.lastCommit)
                        Spacer(minLength: 8)
                        Group {
                            if let h = r.head {
                                Chip(text: h, symbol: "arrow.triangle.branch")
                            } else {
                                Text("–").font(.callout).foregroundStyle(.tertiary)
                            }
                        }
                        .frame(width: 110, alignment: .trailing)
                        Text(relativeTime(r.lastActivity))
                            .font(.subheadline)
                            .foregroundStyle(.secondary)
                            .frame(width: 100, alignment: .trailing)
                        if !isLocal {
                            HStack(spacing: 4) {
                                RowAction(symbol: "arrow.down.doc", help: "Clone…") { cloneRepo(r) }
                                RowAction(symbol: "externaldrive.badge.plus", help: "Mirror") {
                                    store.run("mirror add", ["mirror", "add", slug, r.name], refreshAfter: true)
                                }
                            }
                            .frame(width: 60, alignment: .trailing)
                        }
                    }
                    .contextMenu {
                        if !isLocal {
                            Button("Clone…") { cloneRepo(r) }
                            Button("Mirror Repository") {
                                store.run("mirror add", ["mirror", "add", slug, r.name], refreshAfter: true)
                            }
                            Divider()
                        }
                        Button("Copy Repository Name") {
                            NSPasteboard.general.clearContents()
                            NSPasteboard.general.setString(r.shortName, forType: .string)
                        }
                    }
                }
            }
        }
    }

    private func cloneRepo(_ r: Repo) {
        if let dir = pickPaths(files: false, multiple: false, prompt: "Clone here").first {
            store.run(
                "clone \(r.shortName)",
                ["clone", "\(slug)/\(r.shortName)", dir.appendingPathComponent((r.shortName as NSString).lastPathComponent).path],
                in: dir,
                icon: "arrow.down.doc"
            )
        }
    }

    private func loadRepos() async {
        loadingRepos = true
        defer { loadingRepos = false }
        do {
            repos = try await CLI.query("repos", isLocal ? nil : slug)
            reposError = nil
        } catch {
            repos = []
            reposError = error.localizedDescription
        }
    }
}

/// The busiest processes of a device (`devcmd top`), refreshed while visible.
struct ProcessesSection: View {
    let slug: String
    @State private var top: TopList?
    @State private var error: String?
    @State private var paused = false

    var body: some View {
        TableBox(
            title: "Processes",
            symbol: "cpu",
            tint: Theme.magenta,
            detail: top.map { "%CPU per core · \(plural($0.cpus, "core"))" },
            count: top.map { min($0.processes.count, 12) }
        ) {
            if paused {
                Chip(text: "Paused", color: Theme.yellow)
            }
            IconButton(symbol: paused ? "play.fill" : "pause.fill", help: paused ? "Resume live updates" : "Pause live updates", active: paused) {
                paused.toggle()
            }
        } content: {
            if let error {
                TableRow(last: true) {
                    Label(error, systemImage: "exclamationmark.triangle.fill").foregroundStyle(Theme.yellow)
                }
            } else if let top {
                if top.processes.isEmpty {
                    TableRow(last: true) {
                        Text("No process data reported.").foregroundStyle(.secondary)
                    }
                } else {
                    TableHeaderRow {
                        Text("PID").frame(width: 60, alignment: .trailing)
                        Text("Process").frame(maxWidth: .infinity, alignment: .leading)
                        Text("User").frame(width: 112, alignment: .leading)
                        Text("Memory").frame(width: 78, alignment: .trailing)
                        Text("% CPU").frame(width: 126, alignment: .leading)
                    }
                    let slice = Array(top.processes.prefix(12))
                    ForEach(Array(slice.enumerated()), id: \.element.id) { i, p in
                        TableRow(last: i == slice.count - 1, compact: true) {
                            Text(verbatim: String(p.pid))
                                .font(.callout.monospacedDigit())
                                .foregroundStyle(.secondary)
                                .frame(width: 60, alignment: .trailing)
                            Text(p.name)
                                .font(.callout.weight(.medium))
                                .lineLimit(1)
                                .truncationMode(.middle)
                                .help(p.command)
                                .frame(maxWidth: .infinity, alignment: .leading)
                            Text(p.user)
                                .font(.callout)
                                .foregroundStyle(.secondary)
                                .lineLimit(1)
                                .frame(width: 112, alignment: .leading)
                            Text(humanBytes(p.rss))
                                .font(.callout.monospacedDigit())
                                .frame(width: 78, alignment: .trailing)
                            HStack(spacing: 6) {
                                ProgressView(value: min(1, p.cpu / 100))
                                    .tint(p.cpu > 90 ? .red : p.cpu > 50 ? .orange : .accentColor)
                                    .frame(width: 70)
                                Text(String(format: "%.0f%%", p.cpu))
                                    .font(.callout.monospacedDigit())
                                    .foregroundStyle(p.cpu > 90 ? AnyShapeStyle(Theme.red) : AnyShapeStyle(.primary))
                                    .frame(width: 46, alignment: .trailing)
                            }
                            .frame(width: 126, alignment: .leading)
                        }
                        .contextMenu {
                            Button("Copy Command") {
                                NSPasteboard.general.clearContents()
                                NSPasteboard.general.setString(p.command, forType: .string)
                            }
                            Button("Copy PID") {
                                NSPasteboard.general.clearContents()
                                NSPasteboard.general.setString("\(p.pid)", forType: .string)
                            }
                        }
                    }
                }
            } else {
                TableRow(last: true) {
                    ProgressView().controlSize(.small)
                    Text("Loading processes…").foregroundStyle(.secondary)
                }
            }
        }
        .task(id: slug) {
            top = nil
            error = nil
            while !Task.isCancelled {
                if !paused {
                    do {
                        top = try await CLI.query("top", slug == "local" ? nil : slug)
                        error = nil
                    } catch {
                        self.error = error.localizedDescription
                    }
                }
                try? await Task.sleep(nanoseconds: 4_000_000_000)
            }
        }
    }
}
