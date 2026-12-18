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
                PillButton(title: "Shell", symbol: "terminal") { CLI.openInTerminal(["shell", "--on", slug], title: "shell · \(peer?.name ?? slug)") }
                if !(o?.online ?? false) {
                    PillButton(title: "Wake", symbol: "power") { store.run("wake", ["wake", slug], icon: "power", refreshAfter: true) }
                }
            }
        } content: {
            if let o { DeviceCard(o: o) }
            if isLocal { localInfo } else { peerInfo }
            reposSection
        }
        .task(id: "\(slug)#\(store.reloadToken)") { await loadRepos() }
    }

    @ViewBuilder private var localInfo: some View {
        if let d = store.state?.device {
            Card {
                SectionHeader(title: "This device")
                FormRow(label: "Platform") { Text(d.platform).font(Theme.mono).foregroundStyle(Theme.text) }
                FormRow(label: "Toolchains") { FlowChips(items: d.tools.map { ($0, Theme.yellow) }) }
                FormRow(label: "Port") { Text(verbatim: String(d.port)).font(Theme.mono).foregroundStyle(Theme.text) }
                FormRow(label: "Certificate") { Text(d.shortFingerprint).font(Theme.mono).foregroundStyle(Theme.text).textSelection(.enabled) }
                FormRow(label: "Service") { ServiceStatus(device: d) }
            }
        }
    }

    @ViewBuilder private var peerInfo: some View {
        if let p = peer {
            Card {
                SectionHeader(title: "Connection")
                FormRow(label: "Address") { Text(p.addr.isEmpty ? "unknown" : p.addr).font(Theme.mono).foregroundStyle(Theme.text).textSelection(.enabled) }
                if let extra = p.extra, !extra.isEmpty {
                    FormRow(label: "Also tried") { Text(extra.joined(separator: ", ")).font(Theme.mono).foregroundStyle(Theme.textDim) }
                }
                FormRow(label: "Certificate") {
                    Text(p.encrypted ? p.shortFingerprint : "paired before encryption – pair again").font(Theme.mono).foregroundStyle(p.encrypted ? Theme.text : Theme.yellow)
                }
                if let mac = p.mac, !mac.isEmpty {
                    FormRow(label: "Wake-on-LAN") { Text(mac).font(Theme.mono).foregroundStyle(Theme.textDim) }
                }
            }
            Card {
                SectionHeader(title: "Actions")
                HStack(spacing: 8) {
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
                HStack(spacing: 8) {
                    Field(placeholder: "tmux session (default: the only one)", text: $tmuxSession, width: 260)
                    PillButton(title: "Hand over tmux session", symbol: "rectangle.on.rectangle") {
                        var args = ["session", "--to", p.slug, "--no-attach"]
                        if !tmuxSession.isEmpty { args += ["--session", tmuxSession] }
                        store.run("session → \(p.name)", args, icon: "rectangle.on.rectangle")
                    }
                }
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
                }
            }
        } else {
            EmptyHint(symbol: "questionmark.circle", title: "Not paired", detail: slug)
        }
    }

    private var reposSection: some View {
        TableBox(title: "Repositories", symbol: "shippingbox", tint: Theme.yellow, detail: loadingRepos ? "loading…" : nil, count: repos.count) {
            if !isLocal {
                PillButton(title: "Mirror all", symbol: "externaldrive.badge.plus") {
                    store.run("mirror add", ["mirror", "add", slug], refreshAfter: true)
                }
            }
        } content: {
            if let reposError {
                TableRow(last: true) { Label(reposError, systemImage: "exclamationmark.triangle.fill").foregroundStyle(Theme.yellow) }
            } else if repos.isEmpty && !loadingRepos {
                TableRow(last: true) {
                    Text(isLocal ? "No repositories shared yet – devcmd share in a project publishes it." : "No repositories on this device.").foregroundStyle(.secondary)
                }
            }
            ForEach(Array(repos.enumerated()), id: \.element.id) { i, r in
                TableRow(last: i == repos.count - 1) {
                    Image(systemName: r.name.hasPrefix("vaults/") ? "books.vertical" : "shippingbox").foregroundStyle(Theme.yellow).frame(width: 18)
                    CellText(title: r.shortName, subtitle: r.lastCommit)
                    Spacer()
                    if let h = r.head { Chip(text: h, symbol: "arrow.triangle.branch") }
                    Text(relativeTime(r.lastActivity)).font(.subheadline).foregroundStyle(.secondary).frame(width: 110, alignment: .trailing)
                    if !isLocal {
                        RowAction(symbol: "arrow.down.doc", help: "Clone…") {
                            if let dir = pickPaths(files: false, multiple: false, prompt: "Clone here").first {
                                store.run("clone \(r.shortName)", ["clone", "\(slug)/\(r.shortName)", dir.appendingPathComponent((r.shortName as NSString).lastPathComponent).path], in: dir, icon: "arrow.down.doc")
                            }
                        }
                        RowAction(symbol: "externaldrive.badge.plus", help: "Mirror") { store.run("mirror add", ["mirror", "add", slug, r.name], refreshAfter: true) }
                    }
                }
            }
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
