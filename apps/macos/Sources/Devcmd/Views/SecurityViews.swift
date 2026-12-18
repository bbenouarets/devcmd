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
        "clipboard": ("doc.on.clipboard", "Read and set the clipboard – text and images"),
        "browse": ("folder", "List and fetch files of your home folder – no hidden files, keys or tokens"),
        "env": ("key", "Read and write the .env files of projects – they hold secrets"),
        "t3": ("arrow.right.arrow.left", "T3 Code: receive threads moved here"),
        "logs": ("text.alignleft", "The devcmd log, container and service logs"),
    ]

    var body: some View {
        PageScaffold(title: "Sharing", subtitle: "What paired devices may use on \(store.state?.device.name ?? "this device")", symbol: "person.2.badge.key", tint: Theme.red) {
            EmptyView()
        } content: {
            let shares = store.state?.shares ?? []
            if shares.isEmpty && store.state == nil {
                LoadingHint(title: "Loading sharing permissions…")
            }
            ForEach(shares) { share in
                Card {
                    HStack(spacing: 12) {
                        IconWell(
                            symbol: notes[share.kind]?.0 ?? "circle",
                            tint: share.on ? Theme.green : .secondary,
                            size: 32
                        )
                        VStack(alignment: .leading, spacing: 2) {
                            Text(share.kind.capitalized).font(.headline).foregroundStyle(.primary)
                            Text(notes[share.kind]?.1 ?? "").font(.callout).foregroundStyle(.secondary)
                        }
                        Spacer(minLength: 12)
                        Toggle(share.kind.capitalized, isOn: Binding(get: { share.on }, set: { on in toggle(share.kind, on) }))
                            .toggleStyle(.switch)
                            .labelsHidden()
                    }
                    if share.on {
                        Divider()
                        VStack(alignment: .leading, spacing: 10) {
                            HStack(alignment: .top, spacing: 10) {
                                Text("Devices")
                                    .font(.callout.weight(.medium))
                                    .foregroundStyle(.secondary)
                                    .frame(width: 64, alignment: .leading)
                                    .padding(.top, 4)
                                FlowLayout(spacing: 6) {
                                    ForEach(store.peers) { p in
                                        let all = share.devices.isEmpty
                                        let on = all || share.devices.contains { $0.id == p.id }
                                        SharePill(title: p.name, selected: on) {
                                            deviceToggle(share, p, on: !on)
                                        }
                                    }
                                    if share.devices.isEmpty {
                                        Text(store.peers.isEmpty ? "No paired devices yet" : "All paired devices")
                                            .font(.caption)
                                            .foregroundStyle(.secondary)
                                            .padding(.vertical, 5)
                                    }
                                }
                            }
                            if share.kind == "builds" {
                                HStack(alignment: .top, spacing: 10) {
                                    Text("Projects")
                                        .font(.callout.weight(.medium))
                                        .foregroundStyle(.secondary)
                                        .frame(width: 64, alignment: .leading)
                                        .padding(.top, 4)
                                    VStack(alignment: .leading, spacing: 8) {
                                        FlowLayout(spacing: 6) {
                                            if share.projects.isEmpty {
                                                Chip(text: "All projects")
                                            }
                                            ForEach(share.projects, id: \.self) { pr in
                                                HStack(spacing: 5) {
                                                    Text(pr).font(.caption.weight(.medium))
                                                    Button {
                                                        Task { await store.quick(["deny", "builds", "--project", pr]) }
                                                    } label: {
                                                        Image(systemName: "xmark")
                                                            .font(.system(size: 8, weight: .bold))
                                                            .foregroundStyle(.secondary)
                                                    }
                                                    .buttonStyle(.borderless)
                                                    .help("Remove \(pr)")
                                                    .accessibilityLabel("Remove project \(pr)")
                                                }
                                                .padding(.horizontal, 8)
                                                .padding(.vertical, 3.5)
                                                .background(Capsule().fill(Color.primary.opacity(0.06)))
                                                .overlay(Capsule().strokeBorder(Color.primary.opacity(0.1), lineWidth: 0.5))
                                            }
                                        }
                                        HStack(spacing: 8) {
                                            Field(placeholder: "restrict to project folder name", text: $newProject, width: 220)
                                                .onSubmit { addProject(share) }
                                            PillButton(title: "Add", symbol: "plus", disabled: newProject.isEmpty) {
                                                addProject(share)
                                            }
                                            .controlSize(.small)
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    private func addProject(_ share: Share) {
        let p = newProject.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !p.isEmpty else { return }
        newProject = ""
        Task { await store.quick(["allow", "builds", "--project", p], success: "Builds only for \(([p] + share.projects).joined(separator: ", "))") }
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

private struct SharePill: View {
    let title: String
    let selected: Bool
    let action: () -> Void
    @State private var hover = false

    var body: some View {
        Button(action: action) {
            HStack(spacing: 4) {
                Image(systemName: selected ? "checkmark.circle.fill" : "circle")
                    .foregroundStyle(selected ? AnyShapeStyle(Color.accentColor) : AnyShapeStyle(.tertiary))
                Text(title)
            }
            .font(.callout)
            .foregroundStyle(selected ? .primary : .secondary)
            .padding(.horizontal, 9)
            .padding(.vertical, 4)
            .background(Capsule().fill(selected ? Theme.selection : (hover ? Color.primary.opacity(0.08) : Color.primary.opacity(0.045))))
            .overlay(Capsule().strokeBorder(selected ? Color.accentColor.opacity(0.4) : Color.primary.opacity(0.09), lineWidth: 0.75))
        }
        .buttonStyle(.plain)
        .onHover { hover = $0 }
        .accessibilityAddTraits(selected ? .isSelected : [])
    }
}

struct SecurityView: View {
    @EnvironmentObject var store: Store
    @State private var code = ""
    @State private var host = ""
    @State private var pairSession: Session?
    @State private var shownCode: String?

    var body: some View {
        PageScaffold(title: "Devices & Keys", subtitle: "Pairing, TLS certificates and revoking lost devices", symbol: "lock.shield", tint: Theme.red) {
            EmptyView()
        } content: {
            Card {
                SectionHeader(title: "Pair a New Device")
                HStack(alignment: .top, spacing: 24) {
                    VStack(alignment: .leading, spacing: 8) {
                        Text("Show a pairing code here").font(.callout.weight(.semibold))
                        if let c = shownCode, pairSession?.running == true {
                            let command = "devcmd pair \(c.replacingOccurrences(of: " ", with: ""))"
                            Text(c)
                                .font(.system(size: 32, weight: .bold, design: .monospaced))
                                .foregroundStyle(Color.accentColor)
                                .textSelection(.enabled)
                                .padding(.horizontal, 12)
                                .padding(.vertical, 6)
                                .background(RoundedRectangle(cornerRadius: 8, style: .continuous).fill(Color.accentColor.opacity(0.09)))
                            HStack(spacing: 4) {
                                Text("On the other device: \(command)")
                                    .font(Theme.monoSmall)
                                    .foregroundStyle(.secondary)
                                    .textSelection(.enabled)
                                CopyButton(text: command, help: "Copy pairing command")
                            }
                            PillButton(title: "Cancel", symbol: "xmark") { pairSession?.stop() }
                                .controlSize(.small)
                        } else if pairSession?.running == true {
                            HStack(spacing: 8) {
                                ProgressView().controlSize(.small)
                                Text("Generating pairing code…").font(.callout).foregroundStyle(.secondary)
                            }
                        } else {
                            Text("Generates a one-time 6-digit code to enter on your other device.")
                                .font(.caption)
                                .foregroundStyle(.secondary)
                            PillButton(title: "Show Code", symbol: "number", prominent: true) { showCode() }
                            if let s = pairSession, let exitCode = s.exitCode {
                                Text(exitCode == 0 ? (s.plain.last { $0.contains("Paired") } ?? "Paired") : (s.plain.last ?? "Pairing failed"))
                                    .font(.callout)
                                    .foregroundStyle(exitCode == 0 ? Theme.green : Theme.red)
                            }
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)

                    Divider().frame(minHeight: 88)

                    VStack(alignment: .leading, spacing: 8) {
                        Text("Enter the code of another device").font(.callout.weight(.semibold))
                        Text("Run devcmd pair on the other device and enter its 6-digit code here.")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                        HStack(spacing: 8) {
                            Field(placeholder: "483 120", text: $code, mono: true, width: 112)
                                .onSubmit { submitPairCode() }
                            Field(placeholder: "address (optional)", text: $host, mono: true, width: 170)
                                .onSubmit { submitPairCode() }
                            PillButton(title: "Pair", symbol: "link", prominent: true, disabled: code.filter(\.isNumber).count < 6) {
                                submitPairCode()
                            }
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
            }

            TableBox(title: "Paired Devices", symbol: "desktopcomputer", tint: Theme.blue, count: store.peers.count) {
                if store.peers.isEmpty {
                    TableRow(last: true) {
                        Text("No paired devices yet. Pair another computer above to get started.").foregroundStyle(.secondary)
                    }
                } else {
                    TableHeaderRow {
                        Spacer().frame(width: 8)
                        Text("Device").frame(maxWidth: .infinity, alignment: .leading)
                        Text("Certificate").frame(width: 190, alignment: .trailing)
                        Text("Actions").frame(width: 52, alignment: .trailing)
                    }
                    ForEach(Array(store.peers.enumerated()), id: \.element.id) { i, p in
                        TableRow(last: i == store.peers.count - 1) {
                            StatusDot(color: store.online(p.slug) ? Theme.green : Color.secondary.opacity(0.4), size: 8)
                            CellText(title: p.name, subtitle: p.addr.isEmpty ? "No address" : p.addr)
                                .frame(maxWidth: .infinity, alignment: .leading)
                            Group {
                                if p.encrypted {
                                    Text(p.shortFingerprint)
                                        .font(Theme.monoSmall)
                                        .foregroundStyle(.secondary)
                                        .textSelection(.enabled)
                                } else {
                                    Chip(text: "Before encryption", color: Theme.yellow, symbol: "exclamationmark.triangle")
                                }
                            }
                            .frame(width: 190, alignment: .trailing)
                            HStack(spacing: 4) {
                                RowAction(symbol: "minus.circle", help: "Unpair \(p.name)") { unpair(p) }
                                RowAction(symbol: "xmark.shield", help: "Revoke – lock out everywhere", role: .destructive) { revoke(p) }
                            }
                            .frame(width: 52, alignment: .trailing)
                        }
                        .contextMenu {
                            Button("Open Device Details") { store.open(.device(p.slug)) }
                            if !p.addr.isEmpty {
                                Button("Copy Address") { copy(p.addr) }
                            }
                            if p.encrypted {
                                Button("Copy Fingerprint") { copy(p.shortFingerprint) }
                            }
                            Divider()
                            Button("Unpair") { unpair(p) }
                            Button("Revoke (Lost Device)…", role: .destructive) { revoke(p) }
                        }
                    }
                }
            }

            Card {
                SectionHeader(title: "This Device's Keys")
                FormRow(label: "Certificate") {
                    HStack(spacing: 6) {
                        Text(store.state?.device.fingerprint ?? "–")
                            .font(Theme.monoSmall)
                            .foregroundStyle(.primary)
                            .textSelection(.enabled)
                            .lineLimit(1)
                            .truncationMode(.middle)
                        if let fp = store.state?.device.fingerprint, !fp.isEmpty {
                            CopyButton(text: fp, help: "Copy full certificate fingerprint")
                        }
                    }
                }
                Divider()
                HStack(spacing: 12) {
                    PillButton(title: "Rotate Keys", symbol: "key.horizontal", prominent: true, tint: Theme.yellow) {
                        if store.confirm("Rotate keys?", "Creates a new certificate and new tokens with every paired device. All of them have to be online.", button: "Rotate", destructive: false) {
                            store.run("rotate", ["rotate"], icon: "key.horizontal", refreshAfter: true)
                        }
                    }
                    Text("Use after revoking a device that may have had a copy of this device's config folder.")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }

            if let revoked = store.state?.revoked, !revoked.isEmpty {
                TableBox(title: "Revoked Devices", symbol: "xmark.shield", tint: Theme.red, count: revoked.count) {
                    TableHeaderRow {
                        Spacer().frame(width: 18)
                        Text("Device").frame(maxWidth: .infinity, alignment: .leading)
                        Text("Revoked").frame(width: 100, alignment: .trailing)
                        Text("Status").frame(width: 220, alignment: .trailing)
                    }
                    ForEach(Array(revoked.enumerated()), id: \.element.id) { i, r in
                        TableRow(last: i == revoked.count - 1, compact: true) {
                            Image(systemName: "xmark.shield.fill").foregroundStyle(Theme.red).frame(width: 18)
                            Text(r.name).font(.body.weight(.medium)).frame(maxWidth: .infinity, alignment: .leading)
                            Text(relativeTime(r.at)).font(.subheadline).foregroundStyle(.secondary).frame(width: 100, alignment: .trailing)
                            Group {
                                if !r.pending.isEmpty {
                                    Chip(text: "Pending: \(r.pending.joined(separator: ", "))", color: Theme.yellow)
                                } else {
                                    Chip(text: "Propagated", color: Theme.green, symbol: "checkmark")
                                }
                            }
                            .frame(width: 220, alignment: .trailing)
                        }
                    }
                }
            }
        }
    }

    private func submitPairCode() {
        let digits = code.filter(\.isNumber)
        guard digits.count >= 6 else { return }
        store.run("pair", ["pair", digits] + (host.isEmpty ? [] : ["--host", host]), icon: "link", refreshAfter: true)
        code = ""
    }

    private func unpair(_ p: Peer) {
        if store.confirm("Unpair \(p.name)?", "Both devices forget each other.", button: "Unpair") {
            Task { await store.quick(["unpair", p.slug], success: "\(p.name) is no longer paired") }
        }
    }

    private func revoke(_ p: Peer) {
        if store.confirm("Lock out \(p.name) everywhere?", "For a lost or stolen device: it is removed here and on every other paired device; its tokens stop working at once.", button: "Revoke") {
            store.run("revoke \(p.name)", ["revoke", p.slug], icon: "xmark.shield", refreshAfter: true)
        }
    }

    private func copy(_ text: String) {
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(text, forType: .string)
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
