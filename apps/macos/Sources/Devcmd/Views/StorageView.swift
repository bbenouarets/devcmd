import SwiftUI

/// What fills the disk (`devcmd space`): safe items to delete at once, items to
/// check first, and the largest folders.
struct StorageView: View {
    @EnvironmentObject var store: Store
    @State private var report: SpaceReport?
    @State private var scanning = false
    @State private var deep = false
    @State private var error: String?
    @State private var unselected: Set<String> = []

    var body: some View {
        PageScaffold(title: "Storage", subtitle: "what fills the disk and what can go", symbol: "internaldrive", tint: Theme.magenta) {
            Toggle("Include Downloads, Documents …", isOn: $deep).toggleStyle(.checkbox).font(.body)
                .help("Also scans Desktop, Documents, Downloads, other apps' data and the Trash – macOS asks for permission")
            if scanning { ProgressView().controlSize(.small) }
            PillButton(title: "Scan", symbol: "magnifyingglass", disabled: scanning) { Task { await load() } }
        } content: {
            if let r = report {
                DiskBar(report: r)
                safeSection(r)
                reviewSection(r)
                foldersSection(r)
                if !r.skipped.isEmpty {
                    Text("Not scanned (macOS asks for permission): \(r.skipped.map(tilde).joined(separator: ", ")) – turn on “Include Downloads, Documents …”")
                        .font(.callout).foregroundStyle(.secondary)
                }
            } else if scanning {
                EmptyHint(symbol: "internaldrive", title: "Measuring …", detail: "Caches, simulators, Docker, Xcode archives and the folders of your home directory – this takes a moment.")
            } else if let error {
                EmptyHint(symbol: "exclamationmark.triangle", title: "Could not measure", detail: error)
            } else {
                EmptyHint(symbol: "internaldrive", title: "Find what fills the disk", detail: "Tool and app caches, simulators, Xcode archives, Docker, AI models, virtual machines and the largest folders.")
            }
        }
        .task { if report == nil { await load() } }
    }

    // MARK: Sections

    @ViewBuilder private func safeSection(_ r: SpaceReport) -> some View {
        let safe = r.items.filter(\.safe)
        if !safe.isEmpty {
            let chosen = safe.filter { !unselected.contains($0.key) }
            let size = chosen.reduce(Int64(0)) { $0 + $1.size }
            TableBox(title: "Safe to delete", symbol: "checkmark.seal", tint: Theme.green, detail: "downloaded or rebuilt when needed", count: safe.count) {
                PillButton(title: "Free \(humanBytes(size))", symbol: "trash", prominent: true, tint: Theme.red, disabled: chosen.isEmpty || scanning) {
                    clean(chosen, question: "Delete \(chosen.count) item(s), \(humanBytes(size))?", detail: "Caches and downloads are deleted right away (not moved to the Trash); the tools fetch or rebuild them when needed.")
                }
            } content: {
                ForEach(Array(safe.enumerated()), id: \.element.id) { i, item in
                    TableRow(last: i == safe.count - 1) {
                        Toggle("", isOn: Binding(get: { !unselected.contains(item.key) }, set: { on in if on { unselected.remove(item.key) } else { unselected.insert(item.key) } }))
                            .toggleStyle(.checkbox).labelsHidden()
                        Text(humanBytes(item.size)).font(.body.monospacedDigit()).frame(width: 80, alignment: .trailing)
                        VStack(alignment: .leading, spacing: 2) {
                            Text(item.name).lineLimit(1)
                            Text(item.note).font(.caption).foregroundStyle(.secondary).lineLimit(1).truncationMode(.tail)
                        }
                        Spacer()
                        Chip(text: item.group, color: Theme.magenta)
                        if let p = item.paths.first { RowAction(symbol: "folder", help: "Show in Finder") { reveal(p) } }
                    }
                }
            }
        }
    }

    @ViewBuilder private func reviewSection(_ r: SpaceReport) -> some View {
        let review = r.items.filter { !$0.safe }
        if !review.isEmpty {
            TableBox(title: "Check first", symbol: "exclamationmark.triangle", tint: Theme.yellow, detail: "data you may still need", count: review.count) {
                ForEach(Array(review.enumerated()), id: \.element.id) { i, item in
                    TableRow(last: i == review.count - 1) {
                        Text(humanBytes(item.size)).font(.body.monospacedDigit()).frame(width: 80, alignment: .trailing)
                        VStack(alignment: .leading, spacing: 2) {
                            Text(item.name).lineLimit(1)
                            Text(item.note).font(.caption).foregroundStyle(.secondary).lineLimit(2)
                        }
                        Spacer()
                        Chip(text: item.group, color: Theme.yellow)
                        if let p = item.paths.first { RowAction(symbol: "folder", help: "Show in Finder") { reveal(p) } }
                        if item.deletable {
                            RowAction(symbol: "trash", help: "Delete …", role: .destructive) {
                                clean([item], question: "Delete \(item.name) (\(humanBytes(item.size)))?", detail: item.note)
                            }
                        }
                    }
                }
            }
        }
    }

    @ViewBuilder private func foldersSection(_ r: SpaceReport) -> some View {
        if !r.folders.isEmpty {
            let top = r.folders.first?.size ?? 1
            TableBox(title: "Largest folders", symbol: "folder", tint: .secondary, detail: "home folder \(humanBytes(r.home))", count: r.folders.count) {
                ForEach(Array(r.folders.enumerated()), id: \.element.id) { i, f in
                    TableRow(last: i == r.folders.count - 1) {
                        Text(humanBytes(f.size)).font(.body.monospacedDigit()).frame(width: 80, alignment: .trailing)
                        ProgressView(value: Double(f.size), total: Double(max(top, 1))).frame(width: 90).tint(Theme.magenta)
                        Text(tilde(f.path)).lineLimit(1).truncationMode(.middle)
                        Spacer()
                        RowAction(symbol: "folder", help: "Show in Finder") { reveal(f.path) }
                    }
                }
            }
        }
    }

    // MARK: Actions

    private func load() async {
        scanning = true
        defer { scanning = false }
        do {
            report = try await CLI.query("space", deep ? "deep" : nil)
            error = nil
        } catch {
            self.error = error.localizedDescription
        }
    }

    private func clean(_ items: [SpaceItem], question: String, detail: String) {
        guard store.confirm(question, detail, button: "Delete") else { return }
        let s = store.run("free disk space", ["space", "--clean"] + items.map(\.key) + ["--yes"] + (deep ? ["--deep"] : []), icon: "internaldrive")
        s.onExit = { _ in Task { @MainActor in await load() } }
    }

    private func reveal(_ path: String) {
        NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: path)])
    }

    private func tilde(_ p: String) -> String {
        let home = NSHomeDirectory()
        return p.hasPrefix(home) ? "~" + p.dropFirst(home.count) : p
    }
}

/// Used and free space as one bar.
private struct DiskBar: View {
    let report: SpaceReport
    var body: some View {
        let used = max(report.diskTotal - report.diskFree, 0)
        let share = report.diskTotal > 0 ? Double(used) / Double(report.diskTotal) : 0
        let safe = report.items.filter(\.safe).reduce(Int64(0)) { $0 + $1.size }
        Card {
            HStack(alignment: .firstTextBaseline) {
                Text("\(humanBytes(report.diskFree)) free").font(.title2.weight(.semibold))
                Text("of \(humanBytes(report.diskTotal))").foregroundStyle(.secondary)
                Spacer()
                if safe > 0 { Text("\(humanBytes(safe)) can go safely").foregroundStyle(Theme.green) }
            }
            ProgressView(value: share).tint(share > 0.9 ? Theme.red : share > 0.75 ? Theme.yellow : Color.accentColor)
        }
    }
}
