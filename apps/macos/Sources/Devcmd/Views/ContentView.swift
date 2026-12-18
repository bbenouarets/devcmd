import SwiftUI

/// Set by `--snapshot`: render without AppKit-only backgrounds.
var snapshotMode = false

struct ContentView: View {
    @EnvironmentObject var store: Store

    var body: some View {
        ZStack {
            if snapshotMode {
                // Offscreen rendering cannot show the desktop: a stand-in.
                LinearGradient(colors: [Color(red: 0.16, green: 0.20, blue: 0.30), Color(red: 0.10, green: 0.12, blue: 0.18), Color(red: 0.20, green: 0.14, blue: 0.22)], startPoint: .topLeading, endPoint: .bottomTrailing)
            } else {
                VisualEffect(material: .hudWindow).ignoresSafeArea()
            }
            Color.black.opacity(0.28).ignoresSafeArea()
            VStack(spacing: 0) {
                HStack(spacing: 8) {
                    if store.sidebarOpen {
                        SidebarView()
                            .frame(width: 262)
                            .panel(Theme.panel)
                            .transition(.move(edge: .leading).combined(with: .opacity))
                    }
                    VStack(spacing: 8) {
                        VStack(spacing: 0) {
                            TabBar()
                            Divider().overlay(Theme.separator)
                            PageView(page: store.page)
                                .frame(maxWidth: .infinity, maxHeight: .infinity)
                        }
                        .panel(Theme.panelStrong)
                        if store.panelOpen {
                            TerminalPanel()
                                .frame(height: 250)
                                .panel(Theme.panelStrong)
                        }
                    }
                }
                .padding(.horizontal, 8)
                .padding(.top, store.sidebarOpen ? 8 : 8)
                StatusBar()
            }
            if let n = store.notice {
                VStack {
                    Spacer()
                    HStack(spacing: 8) {
                        Image(systemName: n.error ? "exclamationmark.triangle.fill" : "checkmark.circle.fill")
                            .foregroundStyle(n.error ? Theme.red : Theme.green)
                        Text(n.text).font(.system(size: 12.5)).foregroundStyle(Theme.text).lineLimit(3)
                    }
                    .padding(.horizontal, 14)
                    .padding(.vertical, 9)
                    .background(.ultraThinMaterial, in: Capsule())
                    .overlay(Capsule().strokeBorder(Color.white.opacity(0.1)))
                    .padding(.bottom, 44)
                }
                .transition(.move(edge: .bottom).combined(with: .opacity))
                .animation(.spring(duration: 0.3), value: store.notice?.id)
            }
        }
        .background(WindowStyler())
        .ignoresSafeArea()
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

/// Scrollable page body with a title row.
struct PageScaffold<Actions: View, Content: View>: View {
    let title: String
    var subtitle: String? = nil
    var symbol: String = "circle"
    var tint: Color = Theme.accent
    @ViewBuilder var actions: Actions
    @ViewBuilder var content: Content

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 10) {
                Image(systemName: symbol).font(.system(size: 14, weight: .medium)).foregroundStyle(tint)
                Text(title).font(.system(size: 14, weight: .semibold)).foregroundStyle(Theme.text)
                if let subtitle {
                    Text(subtitle).font(.system(size: 12)).foregroundStyle(Theme.textDim).lineLimit(1).truncationMode(.middle)
                }
                Spacer()
                actions
            }
            .padding(.horizontal, 16)
            .frame(height: 40)
            .background(Color.white.opacity(0.02))
            Divider().overlay(Theme.separator)
            Scrolling {
                VStack(alignment: .leading, spacing: 14) { content }
                    .padding(16)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            .scrollContentBackground(.hidden)
        }
    }
}
