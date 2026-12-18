import SwiftUI

/// The navigator: a native source list with collapsible sections.
struct SidebarView: View {
    @EnvironmentObject var store: Store
    @AppStorage("sidebar.collapsed") private var collapsedRaw = ""

    var body: some View {
        List(selection: Binding<Page?>(get: { store.page }, set: { if let p = $0 { store.open(p) } })) {
            section("Devices") {
                row(.dashboard)
                deviceRow(.device("local"), name: store.state?.device.name ?? "This device", online: true, note: "this device")
                ForEach(store.peers) { p in
                    deviceRow(.device(p.slug), name: p.name, online: store.online(p.slug), note: nil)
                }
            }
            section("Project") {
                row(.build)
                row(.benchmarks)
                row(.release)
                row(.profile)
                row(.devcontainer)
                row(.handoff, badge: store.state?.handoffs.count ?? 0)
            }
            section("Services") {
                row(.docker)
                row(.databases)
                row(.ports)
                row(.logs)
            }
            section("Sync") {
                row(.vaults, badge: store.state?.vaults.reduce(0) { $0 + $1.conflicts.count } ?? 0)
                row(.mirrors)
                row(.files)
            }
            section("Automation") {
                row(.schedules)
                row(.storage)
                row(.clean)
            }
            section("Security") {
                row(.sharing)
                row(.security)
            }
        }
        .listStyle(.sidebar)
        .toolbar {
            ToolbarItem {
                Button { store.chooseProject() } label: {
                    Label("Open Project", systemImage: "folder.badge.plus")
                }
                .help(store.project.map { "Project: \($0.path) – open another (⌘O)" } ?? "Open a project (⌘O)")
            }
        }
    }

    private var collapsed: Set<String> {
        Set(collapsedRaw.split(separator: ",").map(String.init))
    }

    @ViewBuilder
    private func section<C: View>(_ title: String, @ViewBuilder content: () -> C) -> some View {
        Section(isExpanded: Binding(
            get: { !collapsed.contains(title) },
            set: { open in
                var c = collapsed
                if open { c.remove(title) } else { c.insert(title) }
                collapsedRaw = c.sorted().joined(separator: ",")
            }
        )) {
            content()
        } header: {
            Text(title)
        }
    }

    @ViewBuilder
    private func row(_ page: Page, badge: Int = 0) -> some View {
        let title = page.title(store)
        Label(title, systemImage: page.symbol)
            .badge(badge)
            .tag(page)
    }

    @ViewBuilder
    private func deviceRow(_ page: Page, name: String, online: Bool, note: String?) -> some View {
        Group {
            Label {
                HStack {
                    Text(name)
                    Spacer()
                    if let note { Text(note).font(.caption).foregroundStyle(.tertiary) }
                    StatusDot(color: online ? .green : .gray, size: 7)
                }
            } icon: {
                Image(systemName: page.symbol)
            }
            .tag(page)
            .contextMenu {
                if case .device(let slug) = page, slug != "local" {
                    Button("Open Shell in Terminal") { CLI.openInTerminal(["shell", "--on", slug], title: "shell · \(name)") }
                    Button("Wake") { store.run("wake \(name)", ["wake", slug], icon: "power", refreshAfter: true) }
                    Button("Send Files…") {
                        let paths = pickPaths(prompt: "Send")
                        if !paths.isEmpty { store.run("send → \(name)", ["send"] + paths.map(\.path) + ["--to", slug], icon: "paperplane") }
                    }
                }
            }
        }
    }
}
