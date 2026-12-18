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
        .task(id: slug) { await loadRepos() }
    }

    @ViewBuilder private var localInfo: some View {
        if let d = store.state?.device {
            Card {
                SectionHeader(title: "This device")
                FormRow(label: "Platform") { Text(d.platform).font(Theme.mono).foregroundStyle(Theme.text) }
                FormRow(label: "Toolchains") { FlowChips(items: d.tools.map { ($0, Theme.yellow) }) }
                FormRow(label: "Port") { Text(verbatim: String(d.port)).font(Theme.mono).foregroundStyle(Theme.text) }
                FormRow(label: "Certificate") { Text(d.shortFingerprint).font(Theme.mono).foregroundStyle(Theme.text).textSelection(.enabled) }
                FormRow(label: "Service") {
                    if d.serviceInstalled {
                        Chip(text: "installed", color: Theme.green, symbol: "checkmark")
                    } else {
                        Chip(text: "not installed", color: Theme.yellow, symbol: "exclamationmark.triangle")
                        PillButton(title: "Install", symbol: "arrow.down.circle") { store.run("service install", ["service", "install"], refreshAfter: true) }
                    }
                }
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
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                SectionHeader(title: "Repositories", detail: loadingRepos ? "loading…" : "\(repos.count)")
                if !isLocal {
                    PillButton(title: "Mirror all", symbol: "externaldrive.badge.plus") {
                        store.run("mirror add", ["mirror", "add", slug], refreshAfter: true)
                    }
                }
                PillButton(title: "Reload", symbol: "arrow.clockwise") { Task { await loadRepos() } }
            }
            if let reposError {
                Text(reposError).font(.system(size: 12)).foregroundStyle(Theme.yellow)
            } else if repos.isEmpty && !loadingRepos {
                Text(isLocal ? "No repositories shared yet – devcmd share in a project publishes it." : "No repositories on this device.").font(.system(size: 12)).foregroundStyle(Theme.textFaint)
            }
            VStack(spacing: 0) {
                ForEach(repos) { r in
                    HStack(spacing: 10) {
                        Image(systemName: r.name.hasPrefix("vaults/") ? "books.vertical" : "shippingbox").foregroundStyle(Theme.yellow).frame(width: 18)
                        VStack(alignment: .leading, spacing: 1) {
                            Text(r.shortName).font(.system(size: 13, weight: .medium)).foregroundStyle(Theme.text)
                            Text([r.head.map { "⎇ \($0)" }, r.lastCommit].compactMap { $0 }.joined(separator: "  ·  ")).font(.system(size: 11)).foregroundStyle(Theme.textDim).lineLimit(1)
                        }
                        Spacer()
                        Text(relativeTime(r.lastActivity)).font(.system(size: 11)).foregroundStyle(Theme.textFaint)
                        if !isLocal {
                            PillButton(title: "Clone…", symbol: "arrow.down.doc") {
                                if let dir = pickPaths(files: false, multiple: false, prompt: "Clone here").first {
                                    store.run("clone \(r.shortName)", ["clone", "\(slug)/\(r.shortName)", dir.appendingPathComponent((r.shortName as NSString).lastPathComponent).path], in: dir, icon: "arrow.down.doc")
                                }
                            }
                            PillButton(title: "Mirror", symbol: "externaldrive") { store.run("mirror add", ["mirror", "add", slug, r.name], refreshAfter: true) }
                        }
                    }
                    .padding(.vertical, 8)
                    .padding(.horizontal, 10)
                    Divider().overlay(Theme.separator)
                }
            }
            .background(RoundedRectangle(cornerRadius: 10).fill(Color.white.opacity(0.03)))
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
