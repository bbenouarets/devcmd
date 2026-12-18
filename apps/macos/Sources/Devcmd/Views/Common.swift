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
            Text(label).font(.body).foregroundStyle(Theme.textDim)
            Picker("", selection: $selection) {
                if allowDefault { Text("Default device").tag("") }
                if allowAuto { Text("Least busy (auto)").tag("auto") }
                if allowAll { Text("All build devices").tag("all") }
                if allowDefault || allowAuto || allowAll { Divider() }
                ForEach(candidates) { p in
                    Text(p.name + (store.online(p.slug) ? "" : " (offline)")).tag(p.slug)
                }
            }
            .labelsHidden()
            .frame(maxWidth: 200)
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
            Image(systemName: "folder.fill").font(.system(size: 20)).foregroundStyle(Theme.blue)
            VStack(alignment: .leading, spacing: 2) {
                Text(store.project?.lastPathComponent ?? "No project").font(.title3.weight(.semibold)).foregroundStyle(Theme.text)
                Text(store.project?.path ?? "Open the folder of a Go, Rust, C#, Swift, Node.js, Python or Java project").font(.callout).foregroundStyle(Theme.textDim).lineLimit(1).truncationMode(.middle)
            }
            Spacer()
            if let info = store.projectInfo {
                if let lang = info.lang { Chip(text: lang, color: Theme.yellow, symbol: "chevron.left.forwardslash.chevron.right") }
                if let b = info.branch { Chip(text: b, color: Theme.textDim, symbol: "arrow.triangle.branch") }
            }
            PillButton(title: store.project == nil ? "Open Project…" : "Change…", symbol: "folder") { store.chooseProject() }
        }
        .padding(12)
        .surface()
    }
}

/// An inline output view for a session that belongs to a page.
struct InlineSession: View {
    @ObservedObject var session: Session
    var height: CGFloat = 260

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 8) {
                if session.running { ProgressView().controlSize(.small).scaleEffect(0.7) }
                Text(session.commandLine).font(Theme.monoSmall).foregroundStyle(Theme.textDim).lineLimit(1).truncationMode(.middle)
                Spacer()
                if session.running {
                    PillButton(title: "Stop", symbol: "stop.fill") { session.stop() }
                } else {
                    PillButton(title: "Again", symbol: "arrow.clockwise") { session.restart() }
                }
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 6)
            Divider().overlay(Theme.separator)
            SessionOutput(session: session, font: Theme.monoSmall)
        }
        .frame(height: height)
        .background(Theme.editorBackground)
        .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 10, style: .continuous).strokeBorder(Color(nsColor: .separatorColor), lineWidth: 0.5))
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

/// A labelled row for forms.
struct FormRow<C: View>: View {
    let label: String
    @ViewBuilder var content: C
    var body: some View {
        HStack(spacing: 10) {
            Text(label).font(.body).foregroundStyle(Theme.textDim).frame(width: 110, alignment: .trailing)
            content
            Spacer(minLength: 0)
        }
    }
}

struct ToggleRow: View {
    let title: String
    var detail: String? = nil
    @Binding var on: Bool
    var body: some View {
        Toggle(isOn: $on) {
            VStack(alignment: .leading, spacing: 1) {
                Text(title).font(.body).foregroundStyle(Theme.text)
                if let detail { Text(detail).font(.subheadline).foregroundStyle(Theme.textFaint) }
            }
        }
        .toggleStyle(.switch)
        .controlSize(.small)
    }
}

/// Installed / running state of the background service, with an Install button.
struct ServiceStatus: View {
    @EnvironmentObject var store: Store
    let device: ThisDevice
    var controls = true

    var body: some View {
        HStack(spacing: 6) {
            if device.serviceRunning == true {
                Chip(text: device.serviceInstalled ? "running" : "running (not as a service)", color: Theme.green, symbol: "checkmark")
            } else if device.serviceInstalled {
                Chip(text: "installed, not running", color: Theme.yellow, symbol: "exclamationmark.triangle")
            } else {
                Chip(text: "not installed", color: Theme.yellow, symbol: "exclamationmark.triangle")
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
