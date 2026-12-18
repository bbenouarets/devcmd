import SwiftUI

/// Editor tabs as in Xcode: equal widths across the window.
struct TabBar: View {
    @EnvironmentObject var store: Store

    var body: some View {
        HStack(spacing: 0) {
            ForEach(Array(store.tabs.enumerated()), id: \.element) { i, p in
                if i > 0 { Divider().frame(height: 16) }
                TabItem(page: p)
            }
            Divider().frame(height: 16)
            Menu {
                ForEach(["Devices", "Project", "Services", "Sync", "Automation", "Security"], id: \.self) { group in
                    Section(group) {
                        ForEach(allPages.filter { $0.group == group }) { p in
                            Button { store.open(p) } label: { Label(p.title(store), systemImage: p.symbol) }
                        }
                    }
                }
            } label: {
                Image(systemName: "plus").foregroundStyle(.secondary)
            }
            .menuStyle(.borderlessButton)
            .menuIndicator(.hidden)
            .frame(width: 30)
            .help("Open a page in a new tab")
        }
        .frame(height: 30)
        .background(.bar)
        .overlay(alignment: .bottom) { Divider() }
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
        ZStack {
            HStack(spacing: 5) {
                Image(systemName: page.symbol).imageScale(.small).foregroundStyle(selected ? AnyShapeStyle(Color.accentColor) : AnyShapeStyle(.secondary))
                Text(page.title(store)).lineLimit(1)
            }
            .font(.system(size: 12, weight: selected ? .medium : .regular))
            .foregroundStyle(selected ? .primary : .secondary)
            .padding(.horizontal, 22)
            HStack {
                if hover && store.tabs.count > 1 {
                    Button { store.close(page) } label: {
                        Image(systemName: "xmark").font(.system(size: 9, weight: .bold)).foregroundStyle(.secondary).frame(width: 16, height: 16)
                    }
                    .buttonStyle(.borderless)
                    .help("Close tab")
                }
                Spacer()
            }
            .padding(.leading, 5)
        }
        .frame(maxWidth: .infinity)
        .frame(maxHeight: .infinity)
        .background(selected ? Color(nsColor: .controlBackgroundColor) : (hover ? Color.secondary.opacity(0.06) : .clear))
        .contentShape(Rectangle())
        .onTapGesture { store.page = page }
        .onHover { hover = $0 }
    }
}

/// The debug area: one tab per command, live output.
struct TerminalPanel: View {
    @EnvironmentObject var store: Store

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 8) {
                if store.sessions.isEmpty {
                    Text("Output of builds, tests and other commands appears here").foregroundStyle(.secondary)
                } else {
                    Picker("", selection: Binding(get: { store.activeSessionObject?.id }, set: { store.activeSession = $0 })) {
                        ForEach(store.sessions) { s in SessionLabel(session: s).tag(Optional(s.id)) }
                    }
                    .pickerStyle(.segmented)
                    .labelsHidden()
                    .fixedSize()
                }
                Spacer()
                if let s = store.activeSessionObject {
                    if s.running {
                        IconButton(symbol: "stop.fill", help: "Stop (⌘.)") { s.stop() }
                    } else {
                        IconButton(symbol: "arrow.clockwise", help: "Run again") { s.restart() }
                    }
                    IconButton(symbol: "doc.on.doc", help: "Copy output") {
                        NSPasteboard.general.clearContents()
                        NSPasteboard.general.setString(s.plain.joined(separator: "\n"), forType: .string)
                    }
                    IconButton(symbol: "trash", help: "Clear") { s.clear() }
                    IconButton(symbol: "xmark.circle", help: "Close") { store.closeSession(s) }
                    Divider().frame(height: 14)
                }
                Menu {
                    Button("Shell on This Mac") { CLI.openInTerminal(["shell"], in: store.project, title: "shell") }
                    ForEach(store.peers) { p in
                        Button("Shell on \(p.name)") { CLI.openInTerminal(["shell", "--on", p.slug], title: "shell · \(p.name)") }
                    }
                } label: {
                    Image(systemName: "terminal")
                }
                .menuStyle(.borderlessButton)
                .menuIndicator(.hidden)
                .fixedSize()
                .help("Open a shell in Terminal")
                IconButton(symbol: "rectangle.bottomthird.inset.filled", help: "Hide (⇧⌘Y)") { withAnimation { store.panelOpen = false } }
            }
            .font(.system(size: 12))
            .controlSize(.small)
            .padding(.horizontal, 10)
            .frame(height: 30)
            .background(.bar)
            Divider()
            if let s = store.activeSessionObject {
                SessionOutput(session: s)
                    .background(Theme.editorBackground)
            } else {
                Theme.editorBackground
            }
        }
    }
}

struct SessionLabel: View {
    @ObservedObject var session: Session
    var body: some View {
        Text((session.running ? "◌ " : (session.exitCode == 0 ? "✓ " : (session.exitCode == nil ? "" : "✗ "))) + session.title)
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
                        Label {
                            HStack(spacing: 4) {
                                Text(code == 0 ? "Done" : "Exit code \(code)")
                                if let end = session.ended {
                                    Text("· \(String(format: "%.1f", end.timeIntervalSince(session.started))) s").foregroundStyle(.secondary)
                                }
                            }
                        } icon: {
                            Image(systemName: code == 0 ? "checkmark.circle.fill" : "xmark.octagon.fill")
                        }
                        .font(.system(size: 11))
                        .foregroundStyle(code == 0 ? .green : .red)
                        .padding(.top, 4)
                        .id(-1)
                    }
                }
                .padding(.horizontal, 12)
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
