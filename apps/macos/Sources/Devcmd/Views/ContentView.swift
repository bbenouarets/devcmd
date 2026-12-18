import SwiftUI

/// Xcode-like window: navigator (sidebar), editor tabs with a jump bar, and a
/// debug area at the bottom; run, stop, destination and activity in the toolbar.
struct ContentView: View {
    @EnvironmentObject var store: Store

    var body: some View {
        NavigationSplitView {
            SidebarView()
                .navigationSplitViewColumnWidth(min: 210, ideal: 250, max: 360)
        } detail: {
            Group {
                if store.panelOpen && !store.sessions.isEmpty {
                    VSplitView {
                        editor.frame(minHeight: 260).layoutPriority(1)
                        TerminalPanel().frame(minHeight: 110, idealHeight: 240, maxHeight: .infinity)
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
            Label(n.text, systemImage: n.error ? "exclamationmark.triangle.fill" : "checkmark.circle.fill")
                .symbolRenderingMode(.multicolor)
                .font(.callout)
                .lineLimit(3)
                .padding(.horizontal, 14)
                .padding(.vertical, 8)
                .background(.regularMaterial, in: Capsule())
                .shadow(radius: 6, y: 2)
                .padding(.bottom, 16)
                .transition(.move(edge: .bottom).combined(with: .opacity))
                .animation(.spring(duration: 0.3), value: store.notice?.id)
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
        case .clean: CleanView()
        case .sharing: SharingView()
        case .security: SecurityView()
        }
    }
}

/// A page: jump bar (path and actions) above scrollable content.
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
            HStack(spacing: 5) {
                Image(systemName: "laptopcomputer").foregroundStyle(.secondary).imageScale(.small)
                Text(store.state?.device.name ?? "devcmd").foregroundStyle(.secondary)
                Image(systemName: "chevron.compact.right").foregroundStyle(.tertiary)
                Text(store.page.group).foregroundStyle(.secondary)
                Image(systemName: "chevron.compact.right").foregroundStyle(.tertiary)
                Image(systemName: symbol).foregroundStyle(tint).imageScale(.small)
                Text(title)
                if let subtitle {
                    Text(subtitle).foregroundStyle(.tertiary).lineLimit(1).truncationMode(.middle).padding(.leading, 6)
                }
                Spacer(minLength: 12)
                actions.controlSize(.small)
            }
            .font(.callout)
            .padding(.horizontal, 10)
            .frame(height: 28)
            .background(.bar)
            Divider()
            ScrollView {
                VStack(alignment: .leading, spacing: 18) { content }
                    .padding(.horizontal, 28)
                    .padding(.vertical, 22)
                    .frame(maxWidth: 1120, alignment: .leading)
                    .frame(maxWidth: .infinity)
            }
            .background(Color(nsColor: .windowBackgroundColor))
        }
    }
}

/// Xcode's toolbar: run and stop, the destination, an activity view.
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
            HStack(spacing: 0) {
                Menu {
                    Button("Open Project…") { store.chooseProject() }
                    if let p = store.project { Button("Show in Finder") { NSWorkspace.shared.activateFileViewerSelecting([p]) } }
                } label: {
                    Label(store.project?.lastPathComponent ?? "No Project", systemImage: "folder")
                }
                .labelStyle(.titleAndIcon)
                .menuStyle(.borderlessButton)
                .menuIndicator(.hidden)
                .fixedSize()
                Image(systemName: "chevron.compact.right").foregroundStyle(.tertiary).padding(.horizontal, 2)
                Menu {
                    Picker("Destination", selection: $target) {
                        Text("Default device").tag("")
                        Text("Least busy (auto)").tag("auto")
                        Text("All build devices").tag("all")
                        Divider()
                        ForEach(store.peers) { p in
                            Text(p.name).tag(p.slug)
                        }
                    }
                    .pickerStyle(.inline)
                } label: {
                    Label(destinationName, systemImage: destinationSymbol)
                }
                .labelStyle(.titleAndIcon)
                .menuStyle(.borderlessButton)
                .menuIndicator(.hidden)
                .fixedSize()
                ActivityView().padding(.leading, 10)
            }
        }
        ToolbarItemGroup(placement: .primaryAction) {
            Button { Task { await store.refresh() } } label: { Label("Refresh", systemImage: "arrow.clockwise") }
                .help("Refresh (⇧⌘R)")
            Button { store.open(.security) } label: { Label("Pair", systemImage: "plus") }
                .help("Pair a device")
            Button { withAnimation { store.panelOpen.toggle() } } label: { Label("Debug Area", systemImage: "rectangle.bottomthird.inset.filled") }
                .help("Show or hide the output area (⇧⌘Y)")
        }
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

/// The status display in the middle of the toolbar.
struct ActivityView: View {
    @EnvironmentObject var store: Store

    var body: some View {
        HStack(spacing: 6) {
            if let s = store.activeSessionObject {
                SessionStatus(session: s)
            } else {
                if store.state?.device.serviceInstalled == false {
                    Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(.orange)
                    Text("Background service not installed").foregroundStyle(.secondary)
                } else {
                    Text(store.state?.device.name ?? "devcmd").fontWeight(.medium)
                    Text("Ready").foregroundStyle(.secondary)
                }
            }
        }
        .font(.callout)
        .lineLimit(1)
        .padding(.horizontal, 12)
        .frame(minWidth: 300, maxWidth: 460, minHeight: 24)
        .background(RoundedRectangle(cornerRadius: 7, style: .continuous).fill(Color(nsColor: .quaternarySystemFill)))
    }
}

struct SessionStatus: View {
    @ObservedObject var session: Session
    var body: some View {
        if session.running {
            ProgressView().controlSize(.mini)
            Text("Running \(session.title)…")
        } else if let code = session.exitCode {
            Image(systemName: code == 0 ? "checkmark.circle.fill" : "xmark.octagon.fill")
                .foregroundStyle(code == 0 ? .green : .red)
            Text(code == 0 ? "\(session.title) succeeded" : "\(session.title) failed")
            if let end = session.ended {
                Text("|").foregroundStyle(.tertiary)
                Text(end, style: .time).foregroundStyle(.secondary)
            }
        }
    }
}
