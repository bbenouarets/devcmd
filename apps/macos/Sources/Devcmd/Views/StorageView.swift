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
        PageScaffold(title: "Storage", subtitle: "What fills the disk and what can safely be removed", symbol: "internaldrive", tint: Theme.magenta) {
            Toggle("Include Downloads, Documents…", isOn: $deep)
                .toggleStyle(.checkbox)
                .font(.callout)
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
                    CalloutBanner(
                        symbol: "lock.doc",
                        title: "Some protected folders were skipped",
                        detail: "\(r.skipped.map(tilde).joined(separator: ", ")) – enable “Include Downloads, Documents…” and scan again to measure them.",
                        tint: .secondary
                    )
                }
            } else if scanning {
                LoadingHint(
                    title: "Measuring disk usage…",
                    detail: "Scanning caches, simulators, Docker, Xcode archives and the folders of your home directory."
                )
            } else if let error {
                EmptyHint(symbol: "exclamationmark.triangle", title: "Could not measure storage", detail: error) {
                    PillButton(title: "Try Again", symbol: "arrow.clockwise") { Task { await load() } }
                }
            } else {
                EmptyHint(
                    symbol: "internaldrive",
                    title: "Find what fills the disk",
                    detail: "Tool and app caches, simulators, Xcode archives, Docker, AI models, virtual machines and the largest folders."
                ) {
                    PillButton(title: "Scan Now", symbol: "magnifyingglass", prominent: true) { Task { await load() } }
                }
            }
        }
        .task(id: store.reloadToken) { if report == nil || store.reloadToken > 0 { await load() } }
    }

    // MARK: Sections

    @ViewBuilder private func safeSection(_ r: SpaceReport) -> some View {
        let safe = r.items.filter(\.safe)
        if !safe.isEmpty {
            let chosen = safe.filter { !unselected.contains($0.key) }
            let size = chosen.reduce(Int64(0)) { $0 + $1.size }
            let allSelected = chosen.count == safe.count
            TableBox(title: "Safe to delete", symbol: "checkmark.seal", tint: Theme.green, detail: "Downloaded or rebuilt when needed", count: safe.count) {
                Button(allSelected ? "Select None" : "Select All") {
                    if allSelected {
                        unselected.formUnion(safe.map(\.key))
                    } else {
                        unselected.subtract(safe.map(\.key))
                    }
                }
                .buttonStyle(.bordered)
                PillButton(title: "Free \(humanBytes(size))", symbol: "trash", prominent: true, tint: Theme.red, disabled: chosen.isEmpty || scanning) {
                    clean(
                        chosen,
                        question: "Delete \(plural(chosen.count, "item")), \(humanBytes(size))?",
                        detail: "Caches and downloads are deleted right away (not moved to the Trash); the tools fetch or rebuild them when needed."
                    )
                }
            } content: {
                TableHeaderRow {
                    Spacer().frame(width: 18)
                    Text("Size").frame(width: 78, alignment: .trailing)
                    Text("Item").frame(maxWidth: .infinity, alignment: .leading)
                    Text("Category").frame(width: 98, alignment: .trailing)
                    Spacer().frame(width: 24)
                }
                ForEach(Array(safe.enumerated()), id: \.element.id) { i, item in
                    let isSelected = !unselected.contains(item.key)
                    TableRow(last: i == safe.count - 1) {
                        Toggle(item.name, isOn: Binding(
                            get: { isSelected },
                            set: { on in if on { unselected.remove(item.key) } else { unselected.insert(item.key) } }
                        ))
                        .toggleStyle(.checkbox)
                        .labelsHidden()
                        .frame(width: 18)
                        Text(humanBytes(item.size))
                            .font(.body.monospacedDigit())
                            .frame(width: 78, alignment: .trailing)
                        CellText(title: item.name, subtitle: item.note)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .help(item.note)
                        Chip(text: item.group, color: Theme.magenta)
                            .frame(width: 98, alignment: .trailing)
                        if let p = item.paths.first {
                            RowAction(symbol: "folder", help: "Show in Finder") { reveal(p) }
                        } else {
                            RowActionPlaceholder()
                        }
                    }
                    .contextMenu {
                        Button(isSelected ? "Deselect" : "Select") {
                            if isSelected { unselected.insert(item.key) } else { unselected.remove(item.key) }
                        }
                        if let p = item.paths.first {
                            Divider()
                            Button("Show in Finder") { reveal(p) }
                            Button("Copy Path") { copy(p) }
                        }
                    }
                }
            }
        }
    }

    @ViewBuilder private func reviewSection(_ r: SpaceReport) -> some View {
        let review = r.items.filter { !$0.safe }
        if !review.isEmpty {
            TableBox(title: "Check first", symbol: "exclamationmark.triangle", tint: Theme.yellow, detail: "Data you may still need", count: review.count) {
                TableHeaderRow {
                    Text("Size").frame(width: 78, alignment: .trailing)
                    Text("Item").frame(maxWidth: .infinity, alignment: .leading)
                    Text("Category").frame(width: 98, alignment: .trailing)
                    Text("Actions").frame(width: 52, alignment: .trailing)
                }
                ForEach(Array(review.enumerated()), id: \.element.id) { i, item in
                    TableRow(last: i == review.count - 1) {
                        Text(humanBytes(item.size))
                            .font(.body.monospacedDigit())
                            .frame(width: 78, alignment: .trailing)
                        CellText(title: item.name, subtitle: item.note)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .help(item.note)
                        Chip(text: item.group, color: Theme.yellow)
                            .frame(width: 98, alignment: .trailing)
                        HStack(spacing: 4) {
                            if let p = item.paths.first {
                                RowAction(symbol: "folder", help: "Show in Finder") { reveal(p) }
                            } else {
                                RowActionPlaceholder()
                            }
                            if item.deletable {
                                RowAction(symbol: "trash", help: "Delete…", role: .destructive) {
                                    clean([item], question: "Delete \(item.name) (\(humanBytes(item.size)))?", detail: item.note)
                                }
                            } else {
                                RowActionPlaceholder()
                            }
                        }
                        .frame(width: 52, alignment: .trailing)
                    }
                    .contextMenu {
                        if let p = item.paths.first {
                            Button("Show in Finder") { reveal(p) }
                            Button("Copy Path") { copy(p) }
                        }
                        if item.deletable {
                            Divider()
                            Button("Delete…", role: .destructive) {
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
            TableBox(title: "Largest folders", symbol: "folder", tint: .secondary, detail: "Home folder \(humanBytes(r.home))", count: r.folders.count) {
                TableHeaderRow {
                    Text("Size").frame(width: 78, alignment: .trailing)
                    Text("Share").frame(width: 96, alignment: .leading)
                    Text("Folder").frame(maxWidth: .infinity, alignment: .leading)
                    Spacer().frame(width: 24)
                }
                ForEach(Array(r.folders.enumerated()), id: \.element.id) { i, f in
                    TableRow(last: i == r.folders.count - 1, compact: true) {
                        Text(humanBytes(f.size))
                            .font(.callout.monospacedDigit())
                            .frame(width: 78, alignment: .trailing)
                        ProgressView(value: Double(f.size), total: Double(max(top, 1)))
                            .frame(width: 96)
                            .tint(Theme.magenta)
                        Text(tilde(f.path))
                            .font(.callout)
                            .lineLimit(1)
                            .truncationMode(.middle)
                            .help(f.path)
                            .frame(maxWidth: .infinity, alignment: .leading)
                        RowAction(symbol: "folder", help: "Show in Finder") { reveal(f.path) }
                    }
                    .contextMenu {
                        Button("Show in Finder") { reveal(f.path) }
                        Button("Copy Path") { copy(f.path) }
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

    private func copy(_ path: String) {
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(path, forType: .string)
    }

    private func tilde(_ p: String) -> String {
        let home = NSHomeDirectory()
        return p.hasPrefix(home) ? "~" + p.dropFirst(home.count) : p
    }
}

/// System Settings-style segmented storage overview bar.
private struct DiskBar: View {
    let report: SpaceReport

    var body: some View {
        let total = max(report.diskTotal, 1)
        let used = max(report.diskTotal - report.diskFree, 0)
        let safe = min(used, report.items.filter(\.safe).reduce(Int64(0)) { $0 + $1.size })
        let steadyUsed = max(used - safe, 0)
        let share = Double(used) / Double(total)
        let steadyShare = Double(steadyUsed) / Double(total)
        let safeShare = Double(safe) / Double(total)
        let usedTint: Color = share > 0.9 ? Theme.red : share > 0.75 ? Theme.yellow : .accentColor

        Card {
            HStack(alignment: .firstTextBaseline, spacing: 6) {
                Text("\(humanBytes(report.diskFree)) available")
                    .font(.title3.weight(.semibold).monospacedDigit())
                Text("of \(humanBytes(report.diskTotal))")
                    .font(.callout.monospacedDigit())
                    .foregroundStyle(.secondary)
                Spacer()
                if safe > 0 {
                    Chip(text: "\(humanBytes(safe)) reclaimable safely", color: Theme.green, symbol: "checkmark.seal")
                }
            }

            GeometryReader { g in
                let w = g.size.width
                HStack(spacing: 1) {
                    if steadyShare > 0 {
                        Rectangle()
                            .fill(usedTint.gradient)
                            .frame(width: max(2, w * steadyShare))
                    }
                    if safeShare > 0 {
                        Rectangle()
                            .fill(Theme.green.gradient)
                            .frame(width: max(2, w * safeShare))
                    }
                    Spacer(minLength: 0)
                }
                .background(Color.primary.opacity(0.08))
                .clipShape(RoundedRectangle(cornerRadius: 6, style: .continuous))
                .overlay(RoundedRectangle(cornerRadius: 6, style: .continuous).strokeBorder(Color.primary.opacity(0.08), lineWidth: 0.5))
            }
            .frame(height: 14)

            HStack(spacing: 16) {
                legendDot(usedTint, label: "Used", value: humanBytes(steadyUsed))
                if safe > 0 {
                    legendDot(Theme.green, label: "Safe to delete", value: humanBytes(safe))
                }
                legendDot(Color.primary.opacity(0.18), label: "Free", value: humanBytes(report.diskFree))
                Spacer()
                Text("\(Int((share * 100).rounded()))% used")
                    .font(.caption.monospacedDigit())
                    .foregroundStyle(.secondary)
            }
        }
    }

    private func legendDot(_ color: Color, label: String, value: String) -> some View {
        HStack(spacing: 5) {
            Circle().fill(color).frame(width: 8, height: 8)
            Text(label).font(.caption).foregroundStyle(.secondary)
            Text(value).font(.caption.weight(.medium).monospacedDigit()).foregroundStyle(.primary)
        }
    }
}
