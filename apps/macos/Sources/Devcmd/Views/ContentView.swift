import SwiftUI

/// Xcode-like window: navigator (sidebar), editor tabs with a jump bar, and a
/// debug area at the bottom; run, stop, destination and activity in the toolbar.
struct ContentView: View {
    @EnvironmentObject var store: Store

    var body: some View {
        NavigationSplitView {
            SidebarView()
                .navigationSplitViewColumnWidth(min: 215, ideal: 248, max: 340)
        } detail: {
            Group {
                if store.panelOpen && !store.sessions.isEmpty {
                    VSplitView {
                        editor.frame(minHeight: 260).layoutPriority(1)
                        TerminalPanel().frame(minHeight: 120, idealHeight: 240, maxHeight: .infinity)
                    }
                } else {
                    VStack(spacing: 0) {
                        editor
                        if store.panelOpen {
                            Divider()
                            TerminalPanel().frame(height: 31).clipped()
                        }
                    }
                }
            }
            .overlay(alignment: .bottom) { notice }
        }
        .toolbar { MainToolbar() }
        .navigationTitle(store.project?.lastPathComponent ?? "devcmd")
        .navigationSubtitle(store.projectInfo?.branch ?? store.state?.device.name ?? "")
    }

    private var editor: some View {
        VStack(spacing: 0) {
            TabBar()
            PageView(page: store.page)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }

    @ViewBuilder private var notice: some View {
        if let n = store.notice {
            HStack(spacing: 8) {
                Image(systemName: n.error ? "exclamationmark.triangle.fill" : "checkmark.circle.fill")
                    .symbolRenderingMode(.multicolor)
                Text(n.text)
                    .font(.callout)
                    .lineLimit(3)
                Button {
                    withAnimation(.easeOut(duration: 0.2)) { store.notice = nil }
                } label: {
                    Image(systemName: "xmark")
                        .font(.system(size: 10, weight: .semibold))
                        .foregroundStyle(.secondary)
                        .frame(width: 18, height: 18)
                }
                .buttonStyle(.borderless)
                .help("Dismiss")
                .accessibilityLabel("Dismiss notification")
            }
            .padding(.leading, 14)
            .padding(.trailing, 8)
            .padding(.vertical, 8)
            .background(.regularMaterial, in: Capsule())
            .overlay(Capsule().strokeBorder(Color.primary.opacity(0.12), lineWidth: 0.75))
            .shadow(color: .black.opacity(0.14), radius: 8, y: 3)
            .padding(.bottom, 16)
            .transition(.move(edge: .bottom).combined(with: .opacity))
            .animation(.spring(duration: 0.28), value: store.notice?.id)
        }
    }
}

/// The page for a tab.
struct PageView: View {
    let page: Page
    var body: some View {
        switch page {
        case .dashboard: DashboardView()
        case .device(let slug): DeviceView(slug: slug)
        case .build: BuildView()
        case .benchmarks: BenchView()
        case .release: ReleaseView()
        case .profile: ProfileView()
        case .devcontainer: DevContainerView()
        case .handoff: HandoffView()
        case .docker: DockerView()
        case .databases: DatabasesView()
        case .ports: PortsView()
        case .logs: LogsView()
        case .vaults: VaultsView()
        case .mirrors: MirrorsView()
        case .files: FilesView()
        case .schedules: SchedulesView()
        case .storage: StorageView()
        case .clean: CleanView()
        case .sharing: SharingView()
        case .security: SecurityView()
        }
    }
}

/// A page: interactive Xcode-style jump bar above scrollable content with header and actions.
struct PageScaffold<Actions: View, Content: View>: View {
    @EnvironmentObject var store: Store
    let title: String
    var subtitle: String? = nil
    var symbol: String = "circle"
    var tint: Color = .accentColor
    @ViewBuilder var actions: Actions
    @ViewBuilder var content: Content

    var body: some View {
        VStack(spacing: 0) {
            jumpBar
            Divider()
            ScrollView {
                VStack(alignment: .leading, spacing: 16) {
                    HStack(alignment: .center, spacing: 12) {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(title)
                                .font(.title2.weight(.semibold))
                                .foregroundStyle(.primary)
                            if let subtitle, !subtitle.isEmpty {
                                Text(subtitle)
                                    .font(.callout)
                                    .foregroundStyle(.secondary)
                                    .lineLimit(1)
                                    .truncationMode(.middle)
                            }
                        }
                        Spacer(minLength: 12)
                        HStack(spacing: 8) { actions }
                    }
                    content
                }
                .padding(.horizontal, 24)
                .padding(.vertical, 20)
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .background(Theme.canvasBackground)
        }
    }

    private var jumpBar: some View {
        HStack(spacing: 4) {
            Button { store.open(.dashboard) } label: {
                HStack(spacing: 4) {
                    Image(systemName: "laptopcomputer").imageScale(.small)
                    Text(store.state?.device.name ?? "devcmd")
                }
                .foregroundStyle(.secondary)
            }
            .buttonStyle(.borderless)
            .help("Go to Dashboard")

            Image(systemName: "chevron.compact.right")
                .foregroundStyle(.tertiary)
                .accessibilityHidden(true)

            Menu {
                ForEach(groupPages(for: store.page.group), id: \.self) { p in
                    Button {
                        store.open(p)
                    } label: {
                        Label(p.title(store), systemImage: p.symbol)
                    }
                }
            } label: {
                Text(store.page.group)
                    .foregroundStyle(.secondary)
            }
            .menuStyle(.borderlessButton)
            .menuIndicator(.hidden)
            .fixedSize()
            .help("Jump to another page in \(store.page.group)")

            Image(systemName: "chevron.compact.right")
                .foregroundStyle(.tertiary)
                .accessibilityHidden(true)

            HStack(spacing: 5) {
                Image(systemName: symbol).foregroundStyle(tint).imageScale(.small)
                Text(title).fontWeight(.medium).foregroundStyle(.primary)
            }

            Spacer(minLength: 12)
            if store.loading {
                ProgressView()
                    .controlSize(.mini)
                    .help("Refreshing data…")
            }
        }
        .font(.callout)
        .padding(.horizontal, 12)
        .frame(height: 28)
        .background(.bar)
    }

    private func groupPages(for group: String) -> [Page] {
        switch group {
        case "Devices":
            return [.dashboard, .device("local")] + store.peers.map { .device($0.slug) }
        case "Project":
            return [.build, .benchmarks, .release, .profile, .devcontainer, .handoff]
        case "Services":
            return [.docker, .databases, .ports, .logs]
        case "Sync":
            return [.vaults, .mirrors, .files]
        case "Automation":
            return [.schedules, .storage, .clean]
        case "Security":
            return [.sharing, .security]
        default:
            return [.dashboard]
        }
    }
}

/// Xcode's toolbar: run and stop, the project & destination scheme pill, and an activity view.
struct MainToolbar: ToolbarContent {
    @EnvironmentObject var store: Store
    @AppStorage("build.on") private var target = ""

    var body: some ToolbarContent {
        ToolbarItemGroup(placement: .navigation) {
            Button { store.runSelected() } label: { Label("Run", systemImage: "play.fill") }
                .help("Build and run the project (⌘R)")
            Button { store.stopActive() } label: { Label("Stop", systemImage: "stop.fill") }
                .help("Stop the running command (⌘.)")
                .disabled(!(store.activeSessionObject?.running ?? false))
        }
        ToolbarItem(placement: .principal) {
            HStack(spacing: 10) {
                schemeSelector
                ToolbarActivityView()
            }
        }
        ToolbarItemGroup(placement: .automatic) {
            Spacer()
            Button { store.reloadAll() } label: { Label("Refresh", systemImage: "arrow.clockwise") }
                .help("Refresh all data (⇧⌘R)")
            Button { store.open(.security) } label: { Label("Pair", systemImage: "plus") }
                .help("Pair a new device")
            Button { withAnimation { store.panelOpen.toggle() } } label: {
                Label("Output Area", systemImage: "rectangle.bottomthird.inset.filled")
                    .foregroundStyle(store.panelOpen ? AnyShapeStyle(Color.accentColor) : AnyShapeStyle(.secondary))
            }
            .help(store.panelOpen ? "Hide output area (⇧⌘Y)" : "Show output area (⇧⌘Y)")
        }
    }

    private var schemeSelector: some View {
        HStack(spacing: 2) {
            Menu {
                Button("Open Project…") { store.chooseProject() }
                if let p = store.project {
                    Button("Show in Finder") { NSWorkspace.shared.activateFileViewerSelecting([p]) }
                }
            } label: {
                Label(store.project?.lastPathComponent ?? "No Project", systemImage: "folder")
                    .lineLimit(1)
            }
            .labelStyle(.titleAndIcon)
            .menuStyle(.borderlessButton)
            .menuIndicator(.hidden)
            .fixedSize()
            .help(store.project?.path ?? "Choose a project folder (⌘O)")

            Image(systemName: "chevron.compact.right")
                .foregroundStyle(.tertiary)
                .padding(.horizontal, 2)
                .accessibilityHidden(true)

            Menu {
                Picker("Destination", selection: $target) {
                    Text("Default device").tag("")
                    Text("Least busy (auto)").tag("auto")
                    Text("All build devices").tag("all")
                    if !store.peers.isEmpty { Divider() }
                    ForEach(store.peers) { p in
                        Text(p.name + (store.online(p.slug) ? "" : " (offline)")).tag(p.slug)
                    }
                }
                .pickerStyle(.inline)
            } label: {
                Label(destinationName, systemImage: destinationSymbol)
                    .lineLimit(1)
            }
            .labelStyle(.titleAndIcon)
            .menuStyle(.borderlessButton)
            .menuIndicator(.hidden)
            .fixedSize()
            .help("Destination device for builds and runs (--on)")
        }
        .font(.callout)
        .padding(.horizontal, 9)
        .padding(.vertical, 4)
        .background(RoundedRectangle(cornerRadius: 6, style: .continuous).fill(Color.primary.opacity(0.05)))
        .overlay(RoundedRectangle(cornerRadius: 6, style: .continuous).strokeBorder(Color.primary.opacity(0.09), lineWidth: 0.5))
    }

    private var destinationName: String {
        switch target {
        case "": return "Default device"
        case "auto": return "Least busy"
        case "all": return "All devices"
        default: return store.peer(target)?.name ?? target
        }
    }

    private var destinationSymbol: String {
        switch target {
        case "all": return "square.stack.3d.up"
        case "auto": return "gauge.with.dots.needle.33percent"
        default: return "desktopcomputer"
        }
    }
}

/// Xcode-style compact activity pill showing the active/last command or fleet status.
private struct ToolbarActivityView: View {
    @EnvironmentObject var store: Store

    var body: some View {
        Button {
            if !store.sessions.isEmpty {
                withAnimation { store.panelOpen.toggle() }
            } else {
                store.open(.dashboard)
            }
        } label: {
            Group {
                if let s = store.activeSessionObject {
                    SessionActivityLabel(session: s)
                } else {
                    idleLabel
                }
            }
            .font(.callout)
            .padding(.horizontal, 10)
            .padding(.vertical, 4)
            .frame(minWidth: 130, maxWidth: 220)
            .background(RoundedRectangle(cornerRadius: 6, style: .continuous).fill(Color.primary.opacity(0.045)))
            .overlay(RoundedRectangle(cornerRadius: 6, style: .continuous).strokeBorder(Color.primary.opacity(0.08), lineWidth: 0.5))
        }
        .buttonStyle(.plain)
        .help(store.sessions.isEmpty ? "Open Dashboard" : "Toggle output area (⇧⌘Y)")
    }

    @ViewBuilder private var idleLabel: some View {
        let total = store.overview.count
        let online = store.overview.filter { $0.isLocal || $0.online }.count
        let warnings = store.overview.reduce(0) { $0 + ($1.warnings?.count ?? 0) }
        HStack(spacing: 6) {
            if store.loading && total == 0 {
                ProgressView().controlSize(.mini).scaleEffect(0.75)
                Text("Connecting…").foregroundStyle(.secondary)
            } else if warnings > 0 {
                Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(.orange).imageScale(.small)
                Text(plural(warnings, "warning")).foregroundStyle(.primary).lineLimit(1)
            } else if total > 0 {
                StatusDot(color: online == total ? Theme.green : Theme.yellow, size: 6)
                Text("\(online)/\(total) online").foregroundStyle(.secondary).monospacedDigit().lineLimit(1)
            } else {
                Text("Ready").foregroundStyle(.secondary)
            }
        }
    }
}

private struct SessionActivityLabel: View {
    @ObservedObject var session: Session

    var body: some View {
        HStack(spacing: 6) {
            if session.running {
                ProgressView().controlSize(.mini).scaleEffect(0.72)
                Text(session.title).foregroundStyle(.primary).lineLimit(1).truncationMode(.tail)
            } else if let code = session.exitCode {
                Image(systemName: code == 0 ? "checkmark.circle.fill" : "xmark.circle.fill")
                    .foregroundStyle(code == 0 ? Theme.green : Theme.red)
                    .imageScale(.small)
                Text(session.title).foregroundStyle(.secondary).lineLimit(1).truncationMode(.tail)
            } else {
                Text(session.title).foregroundStyle(.secondary).lineLimit(1)
            }
        }
    }
}
