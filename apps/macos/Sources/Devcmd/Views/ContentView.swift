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
        case .storage: StorageView()
        case .clean: CleanView()
        case .sharing: SharingView()
        case .security: SecurityView()
        }
    }
}

/// A page: jump bar (path) above scrollable content with the page's actions on top.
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
                Spacer(minLength: 12)
                if store.loading { ProgressView().controlSize(.mini) }
            }
            .font(.callout)
            .padding(.horizontal, 10)
            .frame(height: 28)
            .background(.bar)
            Divider()
            ScrollView {
                VStack(alignment: .leading, spacing: 16) {
                    HStack(spacing: 8) {
                        if let subtitle {
                            Text(subtitle).font(.callout).foregroundStyle(.secondary).lineLimit(1).truncationMode(.middle)
                        }
                        Spacer(minLength: 12)
                        actions
                    }
                    .frame(minHeight: 24)
                    content
                }
                .padding(.horizontal, 24)
                .padding(.vertical, 18)
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .background(Theme.editorBackground)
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
            }
        }
        ToolbarItemGroup(placement: .automatic) {
            Spacer()
            Button { store.reloadAll() } label: { Label("Refresh", systemImage: "arrow.clockwise") }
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
