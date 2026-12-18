import AppKit
import SwiftUI

/// Chooses the device for `--on`.
struct DevicePicker: View {
    @EnvironmentObject var store: Store
    @Binding var selection: String
    var label = "on"
    var allowDefault = true
    var allowAuto = false
    var allowAll = false
    /// Only devices that accept builds.
    var buildDevicesOnly = false

    var body: some View {
        HStack(spacing: 6) {
            Text(label)
                .font(.body)
                .foregroundStyle(.secondary)
            Picker(label, selection: $selection) {
                if allowDefault { Text("Default device").tag("") }
                if allowAuto { Text("Least busy (auto)").tag("auto") }
                if allowAll { Text("All build devices").tag("all") }
                if (allowDefault || allowAuto || allowAll) && !candidates.isEmpty { Divider() }
                ForEach(candidates) { p in
                    Text(p.name + (store.online(p.slug) ? "" : " (offline)")).tag(p.slug)
                }
            }
            .labelsHidden()
            .frame(maxWidth: 210)
        }
    }

    private var candidates: [Peer] {
        guard buildDevicesOnly else { return store.peers }
        let ok = Set(store.overview.filter(\.acceptsBuilds).compactMap(\.slug))
        let list = store.peers.filter { ok.contains($0.slug) }
        return list.isEmpty ? store.peers : list
    }
}

/// `--on X` arguments for a picker value.
func onArgs(_ v: String) -> [String] { v.isEmpty ? [] : ["--on", v] }

/// Splits a text field into arguments (quotes respected).
func shellWords(_ s: String) -> [String] {
    var out: [String] = []
    var cur = ""
    var quote: Character? = nil
    var any = false
    for ch in s {
        if let q = quote {
            if ch == q { quote = nil } else { cur.append(ch) }
        } else if ch == "'" || ch == "\"" {
            quote = ch
            any = true
        } else if ch == " " || ch == "\t" {
            if any || !cur.isEmpty { out.append(cur); cur = ""; any = false }
        } else {
            cur.append(ch)
        }
    }
    if any || !cur.isEmpty { out.append(cur) }
    return out
}

/// Header card with the project and its folder.
struct ProjectBanner: View {
    @EnvironmentObject var store: Store

    var body: some View {
        HStack(spacing: 12) {
            IconWell(symbol: "folder.fill", tint: Theme.blue, size: 36)
            VStack(alignment: .leading, spacing: 2) {
                Text(store.project?.lastPathComponent ?? "No project selected")
                    .font(.headline)
                    .foregroundStyle(.primary)
                Text(store.project?.path ?? "Open the folder of a Go, Rust, C#, Swift, Node.js, Python or Java project")
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .truncationMode(.middle)
                    .help(store.project?.path ?? "")
            }
            Spacer(minLength: 12)
            if let info = store.projectInfo {
                if let lang = info.lang {
                    Chip(text: lang, color: Theme.yellow, symbol: "chevron.left.forwardslash.chevron.right")
                }
                if let b = info.branch {
                    Chip(text: b, color: .secondary, symbol: "arrow.triangle.branch")
                }
            }
            if let p = store.project {
                RowAction(symbol: "arrow.up.forward.square", help: "Show in Finder") {
                    NSWorkspace.shared.activateFileViewerSelecting([p])
                }
            }
            PillButton(title: store.project == nil ? "Open Project…" : "Change…", symbol: "folder") {
                store.chooseProject()
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 12)
        .surface()
        .contextMenu {
            Button("Open Project…") { store.chooseProject() }
            if let p = store.project {
                Button("Show in Finder") { NSWorkspace.shared.activateFileViewerSelecting([p]) }
                Button("Copy Path") {
                    NSPasteboard.general.clearContents()
                    NSPasteboard.general.setString(p.path, forType: .string)
                }
            }
        }
    }
}

/// An inline output view for a session that belongs to a page.
struct InlineSession: View {
    @ObservedObject var session: Session
    var height: CGFloat = 260

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 8) {
                if session.running {
                    ProgressView().controlSize(.small).scaleEffect(0.75)
                } else if let code = session.exitCode {
                    Image(systemName: code == 0 ? "checkmark.circle.fill" : "xmark.circle.fill")
                        .foregroundStyle(code == 0 ? Theme.green : Theme.red)
                        .imageScale(.small)
                }
                Text(session.commandLine)
                    .font(Theme.monoSmall)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .truncationMode(.middle)
                    .help(session.commandLine)
                Spacer(minLength: 8)
                CopyButton(text: session.plain.joined(separator: "\n"), help: "Copy output")
                IconButton(symbol: "trash", help: "Clear output") { session.clear() }
                if session.running {
                    PillButton(title: "Stop", symbol: "stop.fill") { session.stop() }
                        .controlSize(.small)
                } else {
                    PillButton(title: "Run again", symbol: "arrow.clockwise") { session.restart() }
                        .controlSize(.small)
                }
            }
            .padding(.horizontal, 12)
            .frame(height: 34)
            .background(.bar)
            Divider()
            SessionOutput(session: session, font: Theme.monoSmall)
        }
        .frame(height: height)
        .background(Theme.editorBackground)
        .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 10, style: .continuous)
                .strokeBorder(Color(nsColor: .separatorColor).opacity(0.75), lineWidth: 0.75)
        )
    }
}

/// Opens files or folders.
func pickPaths(folders: Bool = true, files: Bool = true, multiple: Bool = true, prompt: String = "Choose") -> [URL] {
    let p = NSOpenPanel()
    p.canChooseDirectories = folders
    p.canChooseFiles = files
    p.allowsMultipleSelection = multiple
    p.prompt = prompt
    return p.runModal() == .OK ? p.urls : []
}

func savePath(_ name: String) -> URL? {
    let p = NSSavePanel()
    p.nameFieldStringValue = name
    return p.runModal() == .OK ? p.url : nil
}

/// A labelled row for forms and inspector-style key/value groups.
struct FormRow<C: View>: View {
    let label: String
    var width: CGFloat = 116
    @ViewBuilder var content: C

    var body: some View {
        HStack(alignment: .center, spacing: 12) {
            Text(label)
                .font(.callout)
                .foregroundStyle(.secondary)
                .frame(width: width, alignment: .trailing)
            content
            Spacer(minLength: 0)
        }
        .frame(minHeight: 24)
    }
}

struct ToggleRow: View {
    let title: String
    var detail: String? = nil
    @Binding var on: Bool

    var body: some View {
        HStack(alignment: .center, spacing: 12) {
            VStack(alignment: .leading, spacing: 2) {
                Text(title).font(.body).foregroundStyle(.primary)
                if let detail {
                    Text(detail).font(.caption).foregroundStyle(.secondary)
                }
            }
            Spacer(minLength: 12)
            Toggle(title, isOn: $on)
                .toggleStyle(.switch)
                .controlSize(.small)
                .labelsHidden()
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

/// Installed / running state of the background service, with an Install button.
struct ServiceStatus: View {
    @EnvironmentObject var store: Store
    let device: ThisDevice
    var controls = true

    var body: some View {
        HStack(spacing: 8) {
            if device.serviceRunning == true {
                Chip(text: device.serviceInstalled ? "Running" : "Running (not as a service)", color: Theme.green, symbol: "checkmark.circle.fill")
            } else if device.serviceInstalled {
                Chip(text: "Installed, not running", color: Theme.yellow, symbol: "exclamationmark.triangle")
            } else {
                Chip(text: "Not installed", color: Theme.yellow, symbol: "exclamationmark.triangle")
            }
            if controls && device.serviceRunning != true {
                PillButton(title: device.serviceInstalled ? "Start" : "Install", symbol: "play.circle") {
                    store.run("service install", ["service", "install"], refreshAfter: true)
                }
                .controlSize(.small)
            }
        }
    }
}
