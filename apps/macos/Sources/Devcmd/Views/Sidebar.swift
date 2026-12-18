import SwiftUI

struct SidebarView: View {
    @EnvironmentObject var store: Store
    @State private var expanded: Set<String> = ["Devices", "Project", "Services", "Sync", "Automation", "Security"]

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            // Title bar row: room for the traffic lights, then tools.
            HStack(spacing: 2) {
                Spacer().frame(width: 72)
                IconButton(symbol: "sidebar.left", help: "Hide sidebar (⌃⌘S)") { withAnimation { store.sidebarOpen = false } }
                Spacer()
                IconButton(symbol: "square.grid.2x2", help: "Dashboard", active: store.page == .dashboard) { store.open(.dashboard) }
                IconButton(symbol: "arrow.clockwise", help: "Refresh (⌘R)") { Task { await store.refresh() } }
                IconButton(symbol: "plus.circle", help: "Pair a device") { store.open(.security) }
            }
            .padding(.horizontal, 8)
            .frame(height: 44)

            deviceHeader
                .padding(.horizontal, 12)
                .padding(.bottom, 8)

            Scrolling {
                VStack(alignment: .leading, spacing: 2) {
                    group("Devices") {
                        row(.dashboard)
                        row(.device("local"), title: store.state?.device.name ?? "This device", trailing: AnyView(Text("this").font(.system(size: 10)).foregroundStyle(Theme.textFaint)), dot: Theme.green)
                        ForEach(store.peers) { p in
                            row(.device(p.slug), title: p.name, dot: store.online(p.slug) ? Theme.green : Theme.textFaint)
                        }
                    }
                    group("Project", detail: store.project?.lastPathComponent) {
                        projectRow
                        row(.build)
                        row(.benchmarks)
                        row(.release)
                        row(.profile)
                        row(.devcontainer)
                        row(.handoff, badge: store.state?.handoffs.count ?? 0)
                    }
                    group("Services") {
                        row(.docker)
                        row(.databases)
                        row(.ports)
                        row(.logs)
                    }
                    group("Sync") {
                        row(.vaults, badge: store.state?.vaults.reduce(0) { $0 + $1.conflicts.count } ?? 0, badgeColor: Theme.red)
                        row(.mirrors)
                        row(.files)
                    }
                    group("Automation") {
                        row(.schedules)
                        row(.clean)
                    }
                    group("Security") {
                        row(.sharing)
                        row(.security)
                    }
                }
                .padding(.horizontal, 8)
                .padding(.bottom, 10)
            }

            Divider().overlay(Theme.separator)
            activity
        }
    }

    private var deviceHeader: some View {
        HStack(spacing: 8) {
            let name = store.state?.device.name ?? "devcmd"
            Text(String(name.prefix(2)).uppercased())
                .font(.system(size: 10.5, weight: .bold))
                .foregroundStyle(.white)
                .frame(width: 24, height: 24)
                .background(RoundedRectangle(cornerRadius: 6).fill(LinearGradient(colors: [Theme.blue, Theme.magenta], startPoint: .topLeading, endPoint: .bottomTrailing)))
            MenuButton {
                if let d = store.state?.device {
                    Text("\(d.platform) · devcmd \(d.version)")
                    Text("Certificate \(d.shortFingerprint)")
                    Divider()
                    Button("Copy fingerprint") {
                        NSPasteboard.general.clearContents()
                        NSPasteboard.general.setString(d.fingerprint, forType: .string)
                    }
                }
                Button("Update devcmd on all devices…") {
                    if store.confirm("Update all devices?", "Installs the latest devcmd release here and on every paired device that is online.", button: "Update", destructive: false) {
                        store.run("update", ["update", "--all"], icon: "arrow.down.circle")
                    }
                }
                Button("Open TUI in Terminal") { CLI.openInTerminal(["tui"], in: store.project, title: "devcmd") }
            } label: {
                HStack(spacing: 4) {
                    Text(name).font(.system(size: 13.5, weight: .medium)).foregroundStyle(Theme.text)
                    Image(systemName: "chevron.down").font(.system(size: 9, weight: .semibold)).foregroundStyle(Theme.textDim)
                }
            }
            
            Spacer()
            if store.loading { ProgressView().controlSize(.small).scaleEffect(0.7) }
            if store.state?.device.serviceInstalled == false {
                Image(systemName: "exclamationmark.circle").foregroundStyle(Theme.yellow).help("The background service is not installed – devcmd service install")
            }
        }
    }

    private var projectRow: some View {
        Button { store.chooseProject() } label: {
            HStack(spacing: 8) {
                Image(systemName: "folder").font(.system(size: 12)).foregroundStyle(Theme.blue).frame(width: 18)
                VStack(alignment: .leading, spacing: 1) {
                    Text(store.project?.lastPathComponent ?? "Open project…").font(.system(size: 13)).foregroundStyle(Theme.text).lineLimit(1)
                    if let info = store.projectInfo {
                        Text([info.lang, info.branch.map { "⎇ \($0)" }].compactMap { $0 }.joined(separator: "  ")).font(.system(size: 10.5)).foregroundStyle(Theme.textFaint)
                    }
                }
                Spacer()
                Image(systemName: "ellipsis").font(.system(size: 10)).foregroundStyle(Theme.textFaint)
            }
            .padding(.horizontal, 8)
            .padding(.vertical, 5)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }

    private var activity: some View {
        let running = store.sessions.filter(\.running)
        return Button { store.panelOpen = true } label: {
            HStack(spacing: 6) {
                Image(systemName: "chevron.right").font(.system(size: 9, weight: .semibold)).foregroundStyle(Theme.textFaint)
                Text("Activity").font(.system(size: 12.5)).foregroundStyle(Theme.textDim)
                Spacer()
                if !running.isEmpty {
                    ProgressView().controlSize(.mini).scaleEffect(0.7)
                    Text("\(running.count) running").font(.system(size: 11)).foregroundStyle(Theme.textDim)
                }
            }
            .padding(.horizontal, 14)
            .frame(height: 34)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }

    @ViewBuilder
    private func group<C: View>(_ title: String, detail: String? = nil, @ViewBuilder content: () -> C) -> some View {
        let open = expanded.contains(title)
        Button {
            withAnimation(.easeOut(duration: 0.15)) {
                if open { expanded.remove(title) } else { expanded.insert(title) }
            }
        } label: {
            HStack(spacing: 6) {
                Image(systemName: "chevron.right")
                    .font(.system(size: 9, weight: .semibold))
                    .rotationEffect(.degrees(open ? 90 : 0))
                    .foregroundStyle(Theme.textFaint)
                    .frame(width: 12)
                Image(systemName: open ? "folder.fill" : "folder").font(.system(size: 12)).foregroundStyle(Theme.blue.opacity(0.85))
                Text(title).font(.system(size: 13)).foregroundStyle(Theme.blue)
                Spacer()
            }
            .padding(.horizontal, 6)
            .padding(.vertical, 5)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        if open {
            VStack(alignment: .leading, spacing: 1) { content() }
                .padding(.leading, 14)
                .overlay(alignment: .leading) {
                    Rectangle().fill(Theme.separator).frame(width: 1).padding(.leading, 12)
                }
        }
    }

    private func row(_ page: Page, title: String? = nil, trailing: AnyView? = nil, dot: Color? = nil, badge: Int = 0, badgeColor: Color = Theme.accent) -> some View {
        SidebarRow(page: page, title: title ?? page.title(store), trailing: trailing, dot: dot, badge: badge, badgeColor: badgeColor)
    }
}

struct SidebarRow: View {
    @EnvironmentObject var store: Store
    let page: Page
    let title: String
    var trailing: AnyView?
    var dot: Color?
    var badge: Int
    var badgeColor: Color
    @State private var hover = false

    var body: some View {
        let selected = store.page == page
        Button { store.open(page) } label: {
            HStack(spacing: 8) {
                Image(systemName: page.symbol).font(.system(size: 12)).foregroundStyle(page.tint).frame(width: 18)
                Text(title).font(.system(size: 13)).foregroundStyle(selected ? Theme.blue : Theme.text).lineLimit(1)
                Spacer(minLength: 4)
                if let trailing { trailing }
                if badge > 0 {
                    Text("\(badge)").font(.system(size: 10, weight: .semibold)).foregroundStyle(badgeColor)
                }
                if let dot { StatusDot(color: dot, size: 6) }
            }
            .padding(.horizontal, 8)
            .padding(.vertical, 5)
            .background(RoundedRectangle(cornerRadius: 7).fill(selected ? Theme.selection : (hover ? Theme.rowHover : .clear)))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { hover = $0 }
    }
}
