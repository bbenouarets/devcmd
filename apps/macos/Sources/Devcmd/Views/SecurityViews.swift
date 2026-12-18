import SwiftUI

struct SharingView: View {
    @EnvironmentObject var store: Store
    @State private var newProject = ""

    private let notes: [String: (String, String)] = [
        "builds": ("hammer", "Build, test, run and remote commands – runs their code here"),
        "docker": ("cube.box", "The Docker engine – equals root access on this device"),
        "ports": ("dot.radiowaves.left.and.right", "Services listening on localhost here"),
        "shell": ("terminal", "A shell as your user here"),
        "files": ("doc", "Receive files into the Downloads folder"),
        "clipboard": ("doc.on.clipboard", "Read and set the clipboard"),
        "logs": ("text.alignleft", "The devcmd log, container and service logs"),
    ]

    var body: some View {
        PageScaffold(title: "Sharing", subtitle: "what paired devices may use on \(store.state?.device.name ?? "this device")", symbol: "person.2.badge.key", tint: Theme.red) {
            EmptyView()
        } content: {
            ForEach(store.state?.shares ?? []) { share in
                Card {
                    HStack(spacing: 10) {
                        Image(systemName: notes[share.kind]?.0 ?? "circle").foregroundStyle(share.on ? Theme.green : Theme.textFaint).frame(width: 20)
                        VStack(alignment: .leading, spacing: 2) {
                            Text(share.kind.capitalized).font(.system(size: 13.5, weight: .semibold)).foregroundStyle(Theme.text)
                            Text(notes[share.kind]?.1 ?? "").font(.system(size: 11.5)).foregroundStyle(Theme.textDim)
                        }
                        Spacer()
                        Toggle("", isOn: Binding(get: { share.on }, set: { on in toggle(share.kind, on) }))
                            .toggleStyle(.switch).labelsHidden()
                    }
                    if share.on {
                        HStack(spacing: 6) {
                            Text("Devices:").font(.system(size: 11.5)).foregroundStyle(Theme.textDim)
                            ForEach(store.peers) { p in
                                let all = share.devices.isEmpty
                                let on = all || share.devices.contains { $0.id == p.id }
                                Button {
                                    deviceToggle(share, p, on: !on)
                                } label: {
                                    HStack(spacing: 4) {
                                        Image(systemName: on ? "checkmark.circle.fill" : "circle")
                                        Text(p.name)
                                    }
                                    .font(.system(size: 11.5))
                                    .foregroundStyle(on ? Theme.text : Theme.textFaint)
                                    .padding(.horizontal, 8).padding(.vertical, 4)
                                    .background(Capsule().fill(on ? Theme.selection : Theme.chip))
                                }
                                .buttonStyle(.plain)
                            }
                            if share.devices.isEmpty { Text("(all)").font(.system(size: 11)).foregroundStyle(Theme.textFaint) }
                        }
                        if share.kind == "builds" {
                            HStack(spacing: 6) {
                                Text("Projects:").font(.system(size: 11.5)).foregroundStyle(Theme.textDim)
                                if share.projects.isEmpty { Text("all").font(.system(size: 11.5)).foregroundStyle(Theme.textFaint) }
                                ForEach(share.projects, id: \.self) { pr in
                                    HStack(spacing: 4) {
                                        Text(pr)
                                        Button { Task { await store.quick(["deny", "builds", "--project", pr]) } } label: { Image(systemName: "xmark").font(.system(size: 8, weight: .bold)) }.buttonStyle(.plain)
                                    }
                                    .font(.system(size: 11.5)).foregroundStyle(Theme.text)
                                    .padding(.horizontal, 8).padding(.vertical, 4)
                                    .background(Capsule().fill(Theme.chip))
                                }
                                Field(placeholder: "only project (folder name)", text: $newProject, width: 200)
                                PillButton(title: "Add", symbol: "plus", disabled: newProject.isEmpty) {
                                    let p = newProject
                                    newProject = ""
                                    Task { await store.quick(["allow", "builds", "--project", p], success: "Builds only for \(([p] + share.projects).joined(separator: ", "))") }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    private func toggle(_ kind: String, _ on: Bool) {
        if on, kind == "docker" || kind == "shell" {
            guard store.confirm("Share \(kind) with all paired devices?", kind == "docker" ? "Docker access equals root access on this device." : "A shell can do anything your user can.", button: "Share", destructive: false) else { return }
        }
        Task { await store.quick([on ? "allow" : "deny", kind]) }
    }

    private func deviceToggle(_ share: Share, _ p: Peer, on: Bool) {
        Task {
            if share.devices.isEmpty && !on {
                // From "all" to "all but this one".
                let others = store.peers.filter { $0.id != p.id }.flatMap { ["--for", $0.slug] }
                if others.isEmpty {
                    await store.quick(["deny", share.kind])
                } else {
                    await store.quick(["deny", share.kind])
                    await store.quick(["allow", share.kind] + others)
                }
            } else {
                await store.quick([on ? "allow" : "deny", share.kind, "--for", p.slug])
            }
        }
    }
}

struct SecurityView: View {
    @EnvironmentObject var store: Store
    @State private var code = ""
    @State private var host = ""
    @State private var pairSession: Session?
    @State private var shownCode: String?

    var body: some View {
        PageScaffold(title: "Devices & Keys", subtitle: "pairing, certificates, revoking", symbol: "lock.shield", tint: Theme.red) {
            EmptyView()
        } content: {
            Card {
                SectionHeader(title: "Pair a new device")
                HStack(alignment: .top, spacing: 24) {
                    VStack(alignment: .leading, spacing: 8) {
                        Text("Show a code here").font(.system(size: 12.5, weight: .medium)).foregroundStyle(Theme.text)
                        if let c = shownCode, pairSession?.running == true {
                            Text(c).font(.system(size: 34, weight: .bold, design: .monospaced)).foregroundStyle(Theme.accent).textSelection(.enabled)
                            Text("On the other device: devcmd pair \(c.replacingOccurrences(of: " ", with: ""))").font(Theme.monoSmall).foregroundStyle(Theme.textDim)
                            PillButton(title: "Cancel", symbol: "xmark") { pairSession?.stop() }
                        } else if pairSession?.running == true {
                            ProgressView().controlSize(.small)
                        } else {
                            PillButton(title: "Show code", symbol: "number", prominent: true) { showCode() }
                            if let s = pairSession, let code = s.exitCode {
                                Text(code == 0 ? (s.plain.last { $0.contains("Paired") } ?? "Paired") : (s.plain.last ?? "failed")).font(.system(size: 12)).foregroundStyle(code == 0 ? Theme.green : Theme.red)
                            }
                        }
                    }
                    Divider().frame(height: 90)
                    VStack(alignment: .leading, spacing: 8) {
                        Text("Enter the code of the other device").font(.system(size: 12.5, weight: .medium)).foregroundStyle(Theme.text)
                        HStack(spacing: 8) {
                            Field(placeholder: "483 120", text: $code, mono: true, width: 120)
                            Field(placeholder: "address (optional)", text: $host, mono: true, width: 180)
                            PillButton(title: "Pair", symbol: "link", prominent: true, disabled: code.filter(\.isNumber).count < 6) {
                                store.run("pair", ["pair", code.filter(\.isNumber)] + (host.isEmpty ? [] : ["--host", host]), icon: "link", refreshAfter: true)
                                code = ""
                            }
                        }
                    }
                }
            }
            SectionHeader(title: "Paired devices", detail: "\(store.peers.count)")
            ForEach(store.peers) { p in
                HStack(spacing: 10) {
                    StatusDot(color: store.online(p.slug) ? Theme.green : Theme.textFaint)
                    VStack(alignment: .leading, spacing: 1) {
                        Text(p.name).font(.system(size: 13, weight: .medium)).foregroundStyle(Theme.text)
                        Text("\(p.addr.isEmpty ? "no address" : p.addr) · \(p.encrypted ? "certificate \(p.shortFingerprint)" : "paired before encryption")")
                            .font(.system(size: 11)).foregroundStyle(p.encrypted ? Theme.textDim : Theme.yellow)
                    }
                    Spacer()
                    PillButton(title: "Unpair", symbol: "minus.circle") {
                        if store.confirm("Unpair \(p.name)?", "Both devices forget each other.", button: "Unpair") {
                            Task { await store.quick(["unpair", p.slug], success: "\(p.name) is no longer paired") }
                        }
                    }
                    PillButton(title: "Revoke…", symbol: "xmark.shield", tint: Theme.red) {
                        if store.confirm("Lock out \(p.name) everywhere?", "For a lost or stolen device: it is removed here and on every other paired device; its tokens stop working at once.", button: "Revoke") {
                            store.run("revoke \(p.name)", ["revoke", p.slug], icon: "xmark.shield", refreshAfter: true)
                        }
                    }
                }
                .padding(10)
                .background(RoundedRectangle(cornerRadius: 10).fill(Color.white.opacity(0.035)))
            }
            Card {
                SectionHeader(title: "This device's keys")
                FormRow(label: "Certificate") {
                    Text(store.state?.device.fingerprint ?? "").font(Theme.monoSmall).foregroundStyle(Theme.text).textSelection(.enabled).lineLimit(1).truncationMode(.middle)
                }
                HStack(spacing: 8) {
                    PillButton(title: "Rotate keys", symbol: "key.horizontal", prominent: true, tint: Theme.yellow) {
                        if store.confirm("Rotate keys?", "Creates a new certificate and new tokens with every paired device. All of them have to be online.", button: "Rotate", destructive: false) {
                            store.run("rotate", ["rotate"], icon: "key.horizontal", refreshAfter: true)
                        }
                    }
                    Text("Use it after revoking a device that may have had a copy of this device's config folder.").font(.system(size: 11.5)).foregroundStyle(Theme.textFaint)
                }
            }
            if let revoked = store.state?.revoked, !revoked.isEmpty {
                SectionHeader(title: "Revoked devices")
                ForEach(revoked) { r in
                    HStack(spacing: 8) {
                        Image(systemName: "xmark.shield.fill").foregroundStyle(Theme.red)
                        Text(r.name).font(.system(size: 12.5)).foregroundStyle(Theme.text)
                        Text(relativeTime(r.at)).font(.system(size: 11)).foregroundStyle(Theme.textFaint)
                        if !r.pending.isEmpty { Chip(text: "still to tell: \(r.pending.joined(separator: ", "))", color: Theme.yellow) }
                    }
                }
            }
        }
    }

    private func showCode() {
        shownCode = nil
        let s = store.run("pair", ["pair"], icon: "link", refreshAfter: true)
        pairSession = s
        s.onLine = { line in
            let digits = line.trimmingCharacters(in: .whitespaces)
            if digits.range(of: "^[0-9]{3} [0-9]{3}$", options: .regularExpression) != nil {
                Task { @MainActor in shownCode = digits }
            }
        }
    }
}
