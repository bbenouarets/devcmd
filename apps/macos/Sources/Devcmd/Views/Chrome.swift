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
        }
        .frame(height: 30)
        .background(.bar)
        .overlay(alignment: .bottom) { Divider() }
    }
}

struct TabItem: View {
    @EnvironmentObject var store: Store
    let page: Page
    @State private var hover = false
    @State private var closeHover = false

    var body: some View {
        let selected = store.page == page
        ZStack {
            Button {
                store.page = page
            } label: {
                HStack(spacing: 5) {
                    Image(systemName: page.symbol)
                        .imageScale(.small)
                        .foregroundStyle(selected ? AnyShapeStyle(Color.accentColor) : AnyShapeStyle(.secondary))
                    Text(page.title(store))
                        .lineLimit(1)
                }
                .font(.system(size: 12, weight: selected ? .medium : .regular))
                .foregroundStyle(selected ? .primary : .secondary)
                .padding(.horizontal, 24)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel(page.title(store))
            .accessibilityAddTraits(selected ? .isSelected : [])

            HStack {
                if (hover || selected) && store.tabs.count > 1 {
                    Button { store.close(page) } label: {
                        Image(systemName: "xmark")
                            .font(.system(size: 8.5, weight: .bold))
                            .foregroundStyle(closeHover ? .primary : .secondary)
                            .frame(width: 16, height: 16)
                            .background(Circle().fill(closeHover ? Color.primary.opacity(0.12) : .clear))
                            .opacity(hover ? 1 : 0.45)
                    }
                    .buttonStyle(.borderless)
                    .onHover { closeHover = $0 }
                    .help("Close tab (⇧⌘W)")
                    .accessibilityLabel("Close \(page.title(store)) tab")
                }
                Spacer()
            }
            .padding(.leading, 6)
        }
        .frame(maxWidth: .infinity)
        .frame(maxHeight: .infinity)
        .background(selected ? Theme.canvasBackground : (hover ? Color.primary.opacity(0.045) : Color.primary.opacity(0.015)))
        .overlay(alignment: .top) {
            if selected && store.tabs.count > 1 {
                Rectangle().fill(Color.accentColor).frame(height: 1.5)
            }
        }
        .onHover { hover = $0 }
        .contextMenu {
            if store.tabs.count > 1 {
                Button("Close Tab") { store.close(page) }
                Button("Close Other Tabs") {
                    store.tabs = [page]
                    store.page = page
                }
            }
        }
    }
}

/// The debug area: one tab per command, live output.
struct TerminalPanel: View {
    @EnvironmentObject var store: Store

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 6) {
                if store.sessions.isEmpty {
                    Label("Output of builds, tests and other commands appears here", systemImage: "terminal")
                        .font(.callout)
                        .foregroundStyle(.secondary)
                    Spacer()
                } else {
                    ScrollView(.horizontal, showsIndicators: false) {
                        HStack(spacing: 4) {
                            ForEach(store.sessions) { s in
                                SessionTab(
                                    session: s,
                                    selected: store.activeSessionObject?.id == s.id,
                                    onSelect: { store.activeSession = s.id },
                                    onClose: { store.closeSession(s) }
                                )
                            }
                        }
                        .padding(.vertical, 3)
                    }
                }
                if let s = store.activeSessionObject {
                    Divider().frame(height: 14)
                    if s.running {
                        IconButton(symbol: "stop.fill", help: "Stop (⌘.)", tint: Theme.red) { s.stop() }
                    } else {
                        IconButton(symbol: "arrow.clockwise", help: "Run again") { s.restart() }
                    }
                    CopyButton(text: s.plain.joined(separator: "\n"), help: "Copy output")
                    IconButton(symbol: "trash", help: "Clear output") { s.clear() }
                    IconButton(symbol: "xmark.circle", help: "Close session") { store.closeSession(s) }
                    Divider().frame(height: 14)
                }
                MenuButton(help: "Open a shell in Terminal") {
                    Button("Shell on This Mac") { CLI.openInTerminal(["shell"], in: store.project, title: "shell") }
                    if !store.peers.isEmpty { Divider() }
                    ForEach(store.peers) { p in
                        Button("Shell on \(p.name)") { CLI.openInTerminal(["shell", "--on", p.slug], title: "shell · \(p.name)") }
                    }
                } label: {
                    Image(systemName: "terminal")
                        .foregroundStyle(.secondary)
                }
                IconButton(symbol: "chevron.down", help: "Hide output area (⇧⌘Y)") {
                    withAnimation { store.panelOpen = false }
                }
            }
            .font(.callout)
            .controlSize(.small)
            .padding(.horizontal, 10)
            .frame(height: 31)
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

private struct SessionTab: View {
    @ObservedObject var session: Session
    let selected: Bool
    let onSelect: () -> Void
    let onClose: () -> Void
    @State private var hover = false

    var body: some View {
        HStack(spacing: 5) {
            Button(action: onSelect) {
                HStack(spacing: 5) {
                    if session.running {
                        ProgressView().controlSize(.mini).scaleEffect(0.68)
                    } else if let code = session.exitCode {
                        Image(systemName: code == 0 ? "checkmark.circle.fill" : "xmark.circle.fill")
                            .font(.system(size: 11))
                            .foregroundStyle(code == 0 ? Theme.green : Theme.red)
                    } else {
                        Image(systemName: session.icon)
                            .font(.system(size: 11))
                            .foregroundStyle(.secondary)
                    }
                    Text(session.title)
                        .font(.system(size: 11.5, weight: selected ? .medium : .regular))
                        .foregroundStyle(selected ? .primary : .secondary)
                        .lineLimit(1)
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)

            if hover || selected {
                Button(action: onClose) {
                    Image(systemName: "xmark")
                        .font(.system(size: 8, weight: .bold))
                        .foregroundStyle(.secondary)
                        .frame(width: 14, height: 14)
                }
                .buttonStyle(.borderless)
                .help("Close session")
                .accessibilityLabel("Close \(session.title)")
            }
        }
        .padding(.horizontal, 8)
        .padding(.vertical, 3)
        .background(
            RoundedRectangle(cornerRadius: 6, style: .continuous)
                .fill(selected ? Color.accentColor.opacity(0.14) : (hover ? Color.primary.opacity(0.06) : .clear))
        )
        .overlay(
            RoundedRectangle(cornerRadius: 6, style: .continuous)
                .strokeBorder(selected ? Color.accentColor.opacity(0.32) : .clear, lineWidth: 0.75)
        )
        .onHover { hover = $0 }
        .help(session.commandLine)
    }
}

/// The output of a session, following new lines.
struct SessionOutput: View {
    @ObservedObject var session: Session
    var font: Font = Theme.mono

    var body: some View {
        ScrollViewReader { proxy in
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 1.5) {
                    ForEach(Array(session.lines.enumerated()), id: \.offset) { i, line in
                        Text(line)
                            .font(font)
                            .textSelection(.enabled)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .id(i)
                    }
                    if !session.running, let code = session.exitCode {
                        Label {
                            HStack(spacing: 4) {
                                Text(code == 0 ? "Done" : "Exit code \(code)")
                                    .fontWeight(.medium)
                                if let end = session.ended {
                                    Text("· \(String(format: "%.1f", end.timeIntervalSince(session.started))) s")
                                        .foregroundStyle(.secondary)
                                        .monospacedDigit()
                                }
                            }
                        } icon: {
                            Image(systemName: code == 0 ? "checkmark.circle.fill" : "xmark.octagon.fill")
                        }
                        .font(.subheadline)
                        .foregroundStyle(code == 0 ? Theme.green : Theme.red)
                        .padding(.top, 6)
                        .id(-1)
                    }
                }
                .padding(.horizontal, 14)
                .padding(.vertical, 10)
            }
            .onChange(of: session.lines.count) { _, n in
                if n > 0 { proxy.scrollTo(n - 1, anchor: .bottom) }
            }
            .onChange(of: session.exitCode) { _, _ in
                withAnimation { proxy.scrollTo(-1, anchor: .bottom) }
            }
        }
    }
}
