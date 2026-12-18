import SwiftUI

/// Editor-style tabs of the open pages.
struct TabBar: View {
    @EnvironmentObject var store: Store

    var body: some View {
        HStack(spacing: 4) {
            if !store.sidebarOpen {
                Spacer().frame(width: 70)
                IconButton(symbol: "sidebar.left", help: "Show sidebar") { withAnimation { store.sidebarOpen = true } }
            }
            Scrolling(axis: .horizontal, indicators: false) {
                HStack(spacing: 4) {
                    ForEach(store.tabs) { p in TabItem(page: p) }
                }
                .padding(.vertical, 6)
            }
            MenuButton {
                ForEach(["Devices", "Project", "Services", "Sync", "Automation", "Security"], id: \.self) { group in
                    Section(group) {
                        ForEach(allPages.filter { $0.group == group }) { p in
                            Button { store.open(p) } label: { Label(p.title(store), systemImage: p.symbol) }
                        }
                    }
                }
            } label: {
                Image(systemName: "plus").font(.system(size: 13)).foregroundStyle(Theme.textDim).frame(width: 28, height: 26)
            }
            
            Spacer()
        }
        .padding(.horizontal, 8)
        .frame(height: 46)
    }

    private var allPages: [Page] {
        [.dashboard, .device("local")] + store.peers.map { .device($0.slug) } +
            [.build, .benchmarks, .release, .profile, .devcontainer, .handoff, .docker, .databases, .ports, .logs, .vaults, .mirrors, .files, .schedules, .clean, .sharing, .security]
    }
}

struct TabItem: View {
    @EnvironmentObject var store: Store
    let page: Page
    @State private var hover = false

    var body: some View {
        let selected = store.page == page
        HStack(spacing: 7) {
            Image(systemName: page.symbol).font(.system(size: 11.5)).foregroundStyle(page.tint)
            Text(page.title(store)).font(.system(size: 13)).foregroundStyle(selected ? Theme.text : Theme.textDim).lineLimit(1)
            Button { store.close(page) } label: {
                Image(systemName: "xmark").font(.system(size: 9, weight: .bold)).foregroundStyle(Theme.textDim)
                    .frame(width: 16, height: 16)
                    .background(Circle().fill(hover ? Color.white.opacity(0.08) : .clear))
            }
            .buttonStyle(.plain)
            .opacity(selected || hover ? 1 : 0)
        }
        .padding(.leading, 12)
        .padding(.trailing, 6)
        .frame(height: 30)
        .background(RoundedRectangle(cornerRadius: 8).fill(selected ? Theme.selection : (hover ? Theme.rowHover : .clear)))
        .contentShape(Rectangle())
        .onTapGesture { store.page = page }
        .onHover { hover = $0 }
    }
}

/// The terminal panel at the bottom: one tab per command.
struct TerminalPanel: View {
    @EnvironmentObject var store: Store

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 4) {
                Scrolling(axis: .horizontal, indicators: false) {
                    HStack(spacing: 4) {
                        if store.sessions.isEmpty {
                            Text("Output of builds, tests and other commands appears here")
                                .font(.system(size: 12)).foregroundStyle(Theme.textFaint).padding(.leading, 8)
                        }
                        ForEach(store.sessions) { s in SessionTab(session: s) }
                    }
                    .padding(.vertical, 5)
                }
                MenuButton {
                    Button("Shell on this device (Terminal)") { CLI.openInTerminal(["shell"], in: store.project, title: "shell") }
                    ForEach(store.peers) { p in
                        Button("Shell on \(p.name) (Terminal)") { CLI.openInTerminal(["shell", "--on", p.slug], title: "shell · \(p.name)") }
                    }
                } label: {
                    Image(systemName: "plus").font(.system(size: 13)).foregroundStyle(Theme.textDim).frame(width: 28, height: 26)
                }
                
                Spacer()
                if let s = active {
                    if s.running {
                        IconButton(symbol: "stop.fill", help: "Stop (Ctrl-C)", tint: Theme.red) { s.stop() }
                    } else {
                        IconButton(symbol: "play", help: "Run again") { s.restart() }
                    }
                    IconButton(symbol: "doc.on.doc", help: "Copy output") {
                        NSPasteboard.general.clearContents()
                        NSPasteboard.general.setString(s.plain.joined(separator: "\n"), forType: .string)
                    }
                    IconButton(symbol: "trash", help: "Clear") { s.clear() }
                }
                IconButton(symbol: "chevron.down", help: "Hide (⌘J)") { store.panelOpen = false }
            }
            .padding(.horizontal, 8)
            .frame(height: 40)
            if let s = active {
                SessionOutput(session: s)
            } else {
                Spacer()
            }
        }
    }

    private var active: Session? {
        store.sessions.first { $0.id == store.activeSession } ?? store.sessions.last
    }
}

struct SessionTab: View {
    @EnvironmentObject var store: Store
    @ObservedObject var session: Session
    @State private var hover = false

    var body: some View {
        let selected = store.activeSession == session.id
        HStack(spacing: 6) {
            if session.running {
                ProgressView().controlSize(.mini).scaleEffect(0.6).frame(width: 12)
            } else if let code = session.exitCode {
                Image(systemName: code == 0 ? "checkmark.circle.fill" : "xmark.circle.fill")
                    .font(.system(size: 10.5)).foregroundStyle(code == 0 ? Theme.green : Theme.red)
            }
            Text(session.title).font(.system(size: 12.5, design: .monospaced)).foregroundStyle(selected ? Theme.text : Theme.textDim).lineLimit(1)
            Button { store.closeSession(session) } label: {
                Image(systemName: "xmark").font(.system(size: 8.5, weight: .bold)).foregroundStyle(Theme.textDim).frame(width: 14, height: 14)
            }
            .buttonStyle(.plain)
            .opacity(selected || hover ? 1 : 0)
        }
        .padding(.leading, 10)
        .padding(.trailing, 5)
        .frame(height: 26)
        .frame(minWidth: 90)
        .background(RoundedRectangle(cornerRadius: 7).fill(selected ? Theme.selection : (hover ? Theme.rowHover : .clear)))
        .contentShape(Rectangle())
        .onTapGesture { store.activeSession = session.id }
        .onHover { hover = $0 }
    }
}

/// The output of a session, following new lines.
struct SessionOutput: View {
    @ObservedObject var session: Session
    var font: Font = Theme.mono

    var body: some View {
        ScrollViewReader { proxy in
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 1) {
                    ForEach(Array(session.lines.enumerated()), id: \.offset) { i, line in
                        Text(line).font(font).textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading).id(i)
                    }
                    if !session.running, let code = session.exitCode {
                        HStack(spacing: 6) {
                            Image(systemName: code == 0 ? "checkmark" : "xmark").font(.system(size: 10, weight: .bold))
                            Text(code == 0 ? "done" : "exit code \(code)")
                            if let end = session.ended {
                                Text("· \(String(format: "%.1f", end.timeIntervalSince(session.started))) s").foregroundStyle(Theme.textFaint)
                            }
                        }
                        .font(Theme.monoSmall)
                        .foregroundStyle(code == 0 ? Theme.green : Theme.red)
                        .padding(.top, 4)
                        .id(-1)
                    }
                }
                .padding(.horizontal, 14)
                .padding(.vertical, 8)
            }
            .onChange(of: session.lines.count) { _, n in
                proxy.scrollTo(n - 1, anchor: .bottom)
            }
            .onChange(of: session.exitCode) { _, _ in
                withAnimation { proxy.scrollTo(-1, anchor: .bottom) }
            }
        }
    }
}

/// Breadcrumb and status at the bottom of the window.
struct StatusBar: View {
    @EnvironmentObject var store: Store

    var body: some View {
        HStack(spacing: 6) {
            let crumbs = [store.state?.device.name ?? "devcmd", store.page.group, store.page.title(store)]
            ForEach(Array(crumbs.enumerated()), id: \.offset) { i, c in
                if i > 0 { Image(systemName: "chevron.right").font(.system(size: 8.5, weight: .semibold)).foregroundStyle(Theme.textFaint) }
                Text(c).font(.system(size: 12)).foregroundStyle(i == crumbs.count - 1 ? Theme.text : Theme.textDim)
            }
            if let err = store.loadError {
                Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(Theme.yellow).font(.system(size: 11))
                Text(err).font(.system(size: 11.5)).foregroundStyle(Theme.yellow).lineLimit(1)
            }
            Spacer()
            let online = store.overview.filter { !$0.isLocal && $0.online }.count
            HStack(spacing: 5) {
                StatusDot(color: online > 0 ? Theme.green : Theme.textFaint, size: 6)
                Text("\(online)/\(store.peers.count) online").font(.system(size: 11.5)).foregroundStyle(Theme.textDim)
            }
            .padding(.trailing, 8)
            if let b = store.projectInfo?.branch {
                HStack(spacing: 4) {
                    Image(systemName: "arrow.triangle.branch").font(.system(size: 11))
                    Text(b).font(.system(size: 12))
                }
                .foregroundStyle(Theme.textDim)
                .padding(.trailing, 4)
            }
            IconButton(symbol: "terminal", help: "Terminal (⌘J)", active: store.panelOpen) { store.panelOpen.toggle() }
            SettingsLink {
                Image(systemName: "gearshape").font(.system(size: 13)).foregroundStyle(Theme.textDim).frame(width: 28, height: 26)
            }
            .buttonStyle(.plain)
            .help("Settings")
        }
        .padding(.horizontal, 14)
        .frame(height: 34)
    }
}
