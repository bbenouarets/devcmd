import CoreImage.CIFilterBuiltins
import SwiftUI

struct DockerView: View {
    @EnvironmentObject var store: Store
    @State private var list: ContainerList?
    @State private var loading = false
    @State private var composeOn = ""
    @State private var composeArgs = "up -d"
    @State private var imageNames = ""
    @State private var imageDevice = ""

    var body: some View {
        PageScaffold(title: "Docker", subtitle: "Containers on this device and connected engines", symbol: "cube.box", tint: Theme.cyan) {
            if loading { ProgressView().controlSize(.small) }
        } content: {
            engines
            ForEach(list?.errors ?? [], id: \.self) { e in
                CalloutBanner(symbol: "exclamationmark.triangle.fill", title: e, tint: Theme.yellow)
            }
            if list == nil && loading {
                LoadingHint(title: "Loading containers…", detail: "Querying local Docker and connected remote engines.")
            } else {
                let groups = Dictionary(grouping: list?.containers ?? [], by: { "\($0.device)\u{1}\($0.project)" })
                ForEach(groups.keys.sorted(), id: \.self) { key in
                    if let items = groups[key], !items.isEmpty {
                        containerGroup(items)
                    }
                }
                if (list?.containers.isEmpty ?? false) && !loading {
                    EmptyHint(symbol: "shippingbox", title: "No containers", detail: "Connect another device's engine above to manage its containers here.")
                }
            }
            compose
            images
        }
        .task(id: store.reloadToken) { await load() }
    }

    private var engines: some View {
        TableBox(title: "Engines of other devices", symbol: "server.rack", tint: Theme.cyan, count: store.peers.count) {
            if store.peers.isEmpty {
                TableRow(last: true) { Text("No paired devices.").foregroundStyle(.secondary) }
            } else {
                TableHeaderRow {
                    Spacer().frame(width: 8)
                    Text("Device").frame(maxWidth: .infinity, alignment: .leading)
                    Text("Status").frame(width: 110, alignment: .trailing)
                    Text("Action").frame(width: 100, alignment: .trailing)
                }
                ForEach(Array(store.peers.enumerated()), id: \.element.id) { i, p in
                    let connected = store.state?.dockerConnected.contains(p.slug) ?? false
                    TableRow(last: i == store.peers.count - 1) {
                        StatusDot(color: connected ? Theme.green : Color.secondary.opacity(0.4), size: 8)
                        CellText(title: p.name, subtitle: connected ? "docker --context \(p.slug)" : "Not connected", mono: false)
                            .frame(maxWidth: .infinity, alignment: .leading)
                        Group {
                            if connected {
                                Chip(text: "Connected", color: Theme.green)
                            } else {
                                Chip(text: "Disconnected")
                            }
                        }
                        .frame(width: 110, alignment: .trailing)
                        Group {
                            if connected {
                                PillButton(title: "Disconnect") {
                                    Task { await store.quick(["docker", "disconnect", p.slug]); await load() }
                                }
                                .controlSize(.small)
                            } else {
                                PillButton(title: "Connect", prominent: true) {
                                    Task { await store.quick(["docker", "connect", p.slug], success: "docker --context \(p.slug) now uses \(p.name)'s engine"); await load() }
                                }
                                .controlSize(.small)
                            }
                        }
                        .frame(width: 100, alignment: .trailing)
                    }
                    .contextMenu {
                        if connected {
                            Button("Disconnect Engine") {
                                Task { await store.quick(["docker", "disconnect", p.slug]); await load() }
                            }
                            Button("Copy Context Command") {
                                NSPasteboard.general.clearContents()
                                NSPasteboard.general.setString("docker --context \(p.slug)", forType: .string)
                            }
                        } else {
                            Button("Connect Engine") {
                                Task { await store.quick(["docker", "connect", p.slug], success: "docker --context \(p.slug) now uses \(p.name)'s engine"); await load() }
                            }
                        }
                    }
                }
            }
        }
    }

    private func containerGroup(_ items: [Container]) -> some View {
        let first = items[0]
        return TableBox(
            title: first.project.isEmpty ? "Containers" : first.project,
            symbol: first.project.isEmpty ? "cube" : "square.stack.3d.up",
            tint: Theme.cyan,
            detail: first.device,
            count: items.count
        ) {
            if !first.project.isEmpty {
                RowAction(symbol: "play.fill", help: "docker compose start") { compose(first, ["start"]) }
                RowAction(symbol: "stop.fill", help: "docker compose stop") { compose(first, ["stop"]) }
                RowAction(symbol: "trash", help: "docker compose down", role: .destructive) {
                    if store.confirm("docker compose down \(first.project)?", "Removes the project's containers and networks on \(first.device).", button: "Down") {
                        compose(first, ["down"])
                    }
                }
            }
        } content: {
            TableHeaderRow {
                Spacer().frame(width: 8)
                Text("Container").frame(maxWidth: .infinity, alignment: .leading)
                Text("Status").frame(width: 144, alignment: .leading)
                Text("Ports").frame(width: 210, alignment: .leading)
                Text("Actions").frame(width: 80, alignment: .trailing)
            }
            ForEach(Array(items.enumerated()), id: \.element.id) { i, c in
                TableRow(last: i == items.count - 1) {
                    StatusDot(color: c.running ? Theme.green : Color.secondary.opacity(0.4), size: 8)
                    CellText(title: c.name, subtitle: c.image)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .help("\(c.name) · \(c.image)")
                    Text(c.status)
                        .font(.subheadline)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                        .help(c.status)
                        .frame(width: 144, alignment: .leading)
                    Text(c.ports.isEmpty ? "–" : c.ports)
                        .font(Theme.monoSmall)
                        .foregroundStyle(c.ports.isEmpty ? AnyShapeStyle(.tertiary) : AnyShapeStyle(Theme.cyan))
                        .lineLimit(1)
                        .truncationMode(.middle)
                        .help(c.ports)
                        .frame(width: 210, alignment: .leading)
                    HStack(spacing: 4) {
                        if c.running {
                            RowAction(symbol: "stop.fill", help: "Stop container") { docker(c, ["stop", c.id]) }
                        } else {
                            RowAction(symbol: "play.fill", help: "Start container") { docker(c, ["start", c.id]) }
                        }
                        RowAction(symbol: "text.alignleft", help: "Follow logs") {
                            docker(c, ["logs", "-f", "--tail", "200", c.id], reload: false)
                        }
                        MenuButton(help: "More container actions") {
                            if c.running { Button("Restart") { docker(c, ["restart", c.id]) } }
                            Button("Shell in Container (Terminal)") { openContainerShell(c) }
                            Divider()
                            Button("Copy Container ID") { copy(c.id) }
                            if !c.ports.isEmpty { Button("Copy Ports") { copy(c.ports) } }
                            Button("Database Snapshot…") { store.open(.databases) }
                            Divider()
                            Button("Remove", role: .destructive) { removeContainer(c) }
                        } label: {
                            Image(systemName: "ellipsis.circle").foregroundStyle(.secondary)
                        }
                    }
                    .frame(width: 80, alignment: .trailing)
                }
                .contextMenu {
                    if c.running {
                        Button("Stop") { docker(c, ["stop", c.id]) }
                        Button("Restart") { docker(c, ["restart", c.id]) }
                    } else {
                        Button("Start") { docker(c, ["start", c.id]) }
                    }
                    Button("Follow Logs") { docker(c, ["logs", "-f", "--tail", "200", c.id], reload: false) }
                    Button("Shell in Container (Terminal)") { openContainerShell(c) }
                    Divider()
                    Button("Copy Container ID") { copy(c.id) }
                    if !c.ports.isEmpty { Button("Copy Ports") { copy(c.ports) } }
                    Divider()
                    Button("Remove", role: .destructive) { removeContainer(c) }
                }
            }
        }
    }

    private var compose: some View {
        Card {
            SectionHeader(title: "Compose with the project's files")
            Text("devcmd compose sends the project to the device first, so relative bind mounts work there.")
                .font(.callout)
                .foregroundStyle(.secondary)
            HStack(spacing: 8) {
                DevicePicker(selection: $composeOn)
                Field(placeholder: "up -d", text: $composeArgs, mono: true, width: 200)
                    .onSubmit { runCompose() }
                PillButton(title: "docker compose", symbol: "play.fill", prominent: true, disabled: store.project == nil) {
                    runCompose()
                }
            }
            if store.project == nil {
                Text("Open a project first to run remote Compose commands.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
        }
    }

    private var images: some View {
        Card {
            SectionHeader(title: "Move images without a registry")
            HStack(spacing: 8) {
                Field(placeholder: "myapp:dev postgres:17", text: $imageNames, mono: true)
                    .onSubmit { pushImages() }
                DevicePicker(selection: $imageDevice, label: "device", allowDefault: false)
            }
            HStack(spacing: 8) {
                PillButton(title: "Push there", symbol: "arrow.up.circle", disabled: imageDevice.isEmpty || imageNames.isEmpty) {
                    pushImages()
                }
                PillButton(title: "Pull here", symbol: "arrow.down.circle", disabled: imageDevice.isEmpty || imageNames.isEmpty) {
                    store.run("image pull", ["image", "pull"] + shellWords(imageNames) + ["--from", imageDevice], icon: "arrow.down.circle")
                }
            }
        }
    }

    private func runCompose() {
        guard store.project != nil else { return }
        store.run("compose \(composeArgs)", ["compose"] + onArgs(composeOn) + shellWords(composeArgs), icon: "square.stack.3d.up")
    }

    private func pushImages() {
        guard !imageDevice.isEmpty, !imageNames.isEmpty else { return }
        store.run("image push", ["image", "push"] + shellWords(imageNames) + ["--to", imageDevice], icon: "arrow.up.circle")
    }

    private func openContainerShell(_ c: Container) {
        var a = ["docker"]
        if let h = c.host { a += ["-H", "unix://\(h)"] }
        a += ["exec", "-it", c.id, "sh"]
        openRawTerminal(a, title: c.name)
    }

    private func removeContainer(_ c: Container) {
        if store.confirm("Remove \(c.name)?", "docker rm -f on \(c.device).", button: "Remove") {
            docker(c, ["rm", "-f", c.id])
        }
    }

    private func copy(_ text: String) {
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(text, forType: .string)
    }

    private func docker(_ c: Container, _ args: [String], reload: Bool = true) {
        var a: [String] = []
        if let h = c.host { a += ["-H", "unix://\(h)"] }
        store.runTool("docker \(args.first ?? "") \(c.name)", "docker", a + args, icon: "cube", refreshAfter: reload ? { Task { await load() } } : nil)
    }

    private func compose(_ c: Container, _ args: [String]) {
        var a: [String] = []
        if let h = c.host { a += ["-H", "unix://\(h)"] }
        a += ["compose", "-p", c.project] + args
        let dir = c.host == nil && !c.composeDir.isEmpty && FileManager.default.fileExists(atPath: c.composeDir) ? URL(fileURLWithPath: c.composeDir) : nil
        store.runTool("compose \(args.joined(separator: " ")) \(c.project)", "docker", a, in: dir, icon: "square.stack.3d.up", refreshAfter: { Task { await load() } })
    }

    private func load() async {
        loading = true
        defer { loading = false }
        list = try? await CLI.query("containers")
    }
}

/// A command (not devcmd) in Terminal.app.
func openRawTerminal(_ argv: [String], title: String) {
    let quote = { (s: String) in "'" + s.replacingOccurrences(of: "'", with: "'\\''") + "'" }
    let script = "#!/bin/sh\nexport PATH=\(quote(CLI.environment["PATH"] ?? ""))\nprintf '\\033]0;%s\\007' \(quote(title))\n" + argv.map(quote).joined(separator: " ") + "\n"
    let url = FileManager.default.temporaryDirectory.appendingPathComponent("devcmd-\(UUID().uuidString.prefix(8)).command")
    try? script.write(to: url, atomically: true, encoding: .utf8)
    try? FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: url.path)
    NSWorkspace.shared.open(url)
}

struct DatabasesView: View {
    @EnvironmentObject var store: Store
    @State private var list: ContainerList?
    @State private var loading = false
    @State private var source = ""
    @State private var target = ""
    @State private var database = ""

    var body: some View {
        PageScaffold(title: "Databases", subtitle: "Postgres, MySQL/MariaDB and MongoDB in containers", symbol: "cylinder.split.1x2", tint: Theme.cyan) {
            if loading { ProgressView().controlSize(.small) }
        } content: {
            if !loading, list != nil, candidates.isEmpty {
                CalloutBanner(
                    symbol: "cylinder.split.1x2",
                    title: "No database containers detected",
                    detail: "Start a Postgres, MySQL, MariaDB or MongoDB container locally, or connect a remote Docker engine.",
                    tint: .secondary
                ) {
                    PillButton(title: "Open Docker", symbol: "cube.box") { store.open(.docker) }
                        .controlSize(.small)
                }
            }
            Card {
                SectionHeader(title: "Containers", detail: candidates.isEmpty ? nil : plural(candidates.count, "database"))
                FormRow(label: "From") { picker($source) }
                FormRow(label: "To") { picker($target) }
                FormRow(label: "Database") { Field(placeholder: "all databases", text: $database, mono: true, width: 220) }
            }
            Card {
                SectionHeader(title: "Actions")
                FlowLayout(spacing: 8) {
                    PillButton(title: "Dump to file…", symbol: "square.and.arrow.down", disabled: source.isEmpty) {
                        guard let out = savePath("\(source.replacingOccurrences(of: ":", with: "-")).sql") else { return }
                        store.run("db dump", ["db", "dump", source, "-o", out.path] + dbArg, icon: "cylinder")
                    }
                    PillButton(title: "Restore file…", symbol: "square.and.arrow.up", disabled: target.isEmpty) {
                        guard let file = pickPaths(folders: false, multiple: false, prompt: "Restore").first else { return }
                        if store.confirm("Restore into \(target)?", "\(file.lastPathComponent) overwrites \(database.isEmpty ? "the databases" : database) in \(target).", button: "Restore") {
                            store.run("db restore", ["db", "restore", target, file.path, "-y"] + dbArg, icon: "cylinder")
                        }
                    }
                    PillButton(title: "Copy From → To", symbol: "arrow.right.circle.fill", prominent: true, disabled: source.isEmpty || target.isEmpty || source == target) {
                        if store.confirm("Copy \(source) to \(target)?", "Overwrites \(database.isEmpty ? "the databases" : database) in \(target).", button: "Copy") {
                            store.run("db copy", ["db", "copy", source, target, "-y"] + dbArg, icon: "cylinder")
                        }
                    }
                }
                Text("Credentials come from the container's environment (POSTGRES_USER, MYSQL_ROOT_PASSWORD, …). Containers on other devices require their Docker share.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
        }
        .task(id: store.reloadToken) {
            loading = true
            defer { loading = false }
            list = try? await CLI.query("containers")
        }
    }

    private var dbArg: [String] { database.isEmpty ? [] : ["--db", database] }

    /// Containers that look like databases, as `[device:]name`.
    private var candidates: [(String, String)] {
        let dbs = ["postgres", "mysql", "mariadb", "mongo", "timescale", "postgis"]
        return (list?.containers ?? []).filter { c in dbs.contains { c.image.lowercased().contains($0) } }.map { c in
            let slug = c.isLocal ? nil : store.peers.first { c.device.hasPrefix($0.name) }?.slug
            let spec = slug.map { "\($0):\(c.name)" } ?? c.name
            return (spec, "\(c.name) – \(c.device) · \(c.image)")
        }
    }

    private func picker(_ b: Binding<String>) -> some View {
        Picker("", selection: b) {
            Text("Choose…").tag("")
            ForEach(candidates, id: \.0) { Text($0.1).tag($0.0) }
        }
        .labelsHidden()
        .frame(maxWidth: 420)
    }
}

struct PortsView: View {
    @EnvironmentObject var store: Store
    @State private var list: PortList?
    @State private var loading = false
    @State private var showAll = false
    @State private var exposeURL: String?
    @State private var exposeSession: Session?

    var body: some View {
        PageScaffold(title: "Ports", subtitle: "Dev servers here and on paired devices", symbol: "dot.radiowaves.left.and.right", tint: Theme.cyan) {
            if loading { ProgressView().controlSize(.small) }
            Toggle("Show all listeners", isOn: $showAll)
                .toggleStyle(.switch)
                .controlSize(.small)
        } content: {
            if let url = exposeURL, let s = exposeSession, s.running {
                exposeCard(url, s)
            }
            ForEach(list?.errors ?? [], id: \.self) { e in
                CalloutBanner(symbol: "exclamationmark.triangle.fill", title: e, tint: Theme.yellow)
            }
            if list == nil && loading {
                LoadingHint(title: "Scanning listening ports…", detail: "Checking dev servers on this device and paired peers.")
            } else {
                let rows = (list?.ports ?? []).filter { showAll || $0.dev }
                let groups = Dictionary(grouping: rows, by: \.device)
                ForEach(groups.keys.sorted(), id: \.self) { dev in
                    let items = (groups[dev] ?? []).sorted { $0.port < $1.port }
                    let isLocalGroup = items.first?.slug == nil
                    TableBox(
                        title: dev,
                        symbol: isLocalGroup ? "laptopcomputer" : "desktopcomputer",
                        tint: Theme.blue,
                        count: items.count
                    ) {
                        if let slug = items.first?.slug {
                            PillButton(title: "Auto-forward dev servers", symbol: "arrow.triangle.branch") {
                                store.run("forward --auto \(slug)", ["forward", "--on", slug, "--auto"], icon: "arrow.left.arrow.right")
                            }
                        }
                    } content: {
                        TableHeaderRow {
                            Text("Port").frame(width: 76, alignment: .leading)
                            Text("Service").frame(maxWidth: .infinity, alignment: .leading)
                            Text("Access").frame(width: 112, alignment: .trailing)
                            Text("Actions").frame(width: isLocalGroup ? 52 : 24, alignment: .trailing)
                        }
                        ForEach(Array(items.enumerated()), id: \.element.id) { i, l in
                            TableRow(last: i == items.count - 1) {
                                Text(verbatim: ":\(l.port)")
                                    .font(.system(.body, design: .monospaced).weight(.semibold))
                                    .foregroundStyle(Theme.cyan)
                                    .frame(width: 76, alignment: .leading)
                                CellText(title: l.what, subtitle: l.dir)
                                    .frame(maxWidth: .infinity, alignment: .leading)
                                    .help(listenerTooltip(l))
                                Group {
                                    if l.localOnly {
                                        Chip(text: "localhost", symbol: "lock")
                                    } else {
                                        Chip(text: "network", color: Theme.cyan, symbol: "network")
                                    }
                                }
                                .frame(width: 112, alignment: .trailing)
                                HStack(spacing: 4) {
                                    if l.slug == nil {
                                        RowAction(symbol: "safari", help: "Open http://localhost:\(l.port)") {
                                            openLocal(l.port)
                                        }
                                        RowAction(symbol: "qrcode", help: "Share in local network with a QR code") {
                                            expose(l.port)
                                        }
                                    } else if let slug = l.slug {
                                        RowAction(symbol: "arrow.down.right.circle", help: "Forward to this device and open") {
                                            forwardAndOpen(slug: slug, port: l.port)
                                        }
                                    }
                                }
                                .frame(width: isLocalGroup ? 52 : 24, alignment: .trailing)
                            }
                            .contextMenu {
                                if l.slug == nil {
                                    Button("Open http://localhost:\(l.port)") { openLocal(l.port) }
                                    Button("Share with QR Code") { expose(l.port) }
                                } else if let slug = l.slug {
                                    Button("Forward and Open") { forwardAndOpen(slug: slug, port: l.port) }
                                }
                                Button("Copy URL") {
                                    NSPasteboard.general.clearContents()
                                    NSPasteboard.general.setString("http://localhost:\(l.port)", forType: .string)
                                }
                                if let dir = l.dir, l.slug == nil {
                                    Divider()
                                    Button("Show Folder in Finder") {
                                        NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: dir)])
                                    }
                                }
                            }
                        }
                    }
                }
                if rows.isEmpty && !loading {
                    EmptyHint(
                        symbol: "antenna.radiowaves.left.and.right.slash",
                        title: "No dev servers running",
                        detail: "Vite, Next.js, Django, Rails, Docker containers and other dev servers appear here as they start."
                    )
                }
            }
        }
        .task(id: store.reloadToken) { await load() }
    }

    private func listenerTooltip(_ l: Listener) -> String {
        var parts = [l.what]
        if !l.process.isEmpty { parts.append(l.process) }
        if let pid = l.pid { parts.append("PID \(pid)") }
        if let c = l.container { parts.append("container \(c)") }
        if let dir = l.dir { parts.append(dir) }
        return parts.joined(separator: " · ")
    }

    private func openLocal(_ port: Int) {
        if let url = URL(string: "http://localhost:\(port)") {
            NSWorkspace.shared.open(url)
        }
    }

    private func forwardAndOpen(slug: String, port: Int) {
        let s = store.run("forward \(slug):\(port)", ["forward", "--on", slug, "\(port)"], icon: "arrow.left.arrow.right")
        s.onLine = { line in
            if line.contains("localhost:\(port)") {
                Task { @MainActor in openLocal(port) }
                s.onLine = nil
            }
        }
    }

    private func exposeCard(_ url: String, _ s: Session) -> some View {
        Card {
            HStack(alignment: .top, spacing: 16) {
                if let img = qrImage(url) {
                    Image(nsImage: img)
                        .interpolation(.none)
                        .resizable()
                        .frame(width: 140, height: 140)
                        .padding(8)
                        .background(RoundedRectangle(cornerRadius: 8, style: .continuous).fill(.white))
                        .overlay(RoundedRectangle(cornerRadius: 8, style: .continuous).strokeBorder(Color.primary.opacity(0.1), lineWidth: 0.5))
                }
                VStack(alignment: .leading, spacing: 8) {
                    Chip(text: "Live in local network", color: Theme.green, symbol: "dot.radiowaves.left.and.right")
                    HStack(spacing: 6) {
                        Text(url)
                            .font(.system(size: 15, weight: .medium, design: .monospaced))
                            .foregroundStyle(Theme.cyan)
                            .textSelection(.enabled)
                        CopyButton(text: url, help: "Copy URL")
                    }
                    Text("Scan with your phone or open on another device in this Wi-Fi network until you stop sharing.")
                        .font(.callout)
                        .foregroundStyle(.secondary)
                    HStack(spacing: 8) {
                        PillButton(title: "End now", symbol: "stop.fill", tint: Theme.red) { s.stop() }
                    }
                }
            }
        }
    }

    private func expose(_ port: Int) {
        let s = store.run("expose :\(port)", ["expose", "\(port)"], icon: "qrcode")
        exposeSession = s
        exposeURL = nil
        s.onLine = { line in
            if let r = line.range(of: "http://[^ ]+", options: .regularExpression) {
                Task { @MainActor in exposeURL = String(line[r]) }
            }
        }
    }

    private func load() async {
        loading = true
        defer { loading = false }
        list = try? await CLI.query("ports")
    }
}

func qrImage(_ text: String) -> NSImage? {
    let f = CIFilter.qrCodeGenerator()
    f.message = Data(text.utf8)
    f.correctionLevel = "M"
    guard let out = f.outputImage?.transformed(by: CGAffineTransform(scaleX: 8, y: 8)) else { return nil }
    let rep = NSCIImageRep(ciImage: out)
    let img = NSImage(size: rep.size)
    img.addRepresentation(rep)
    return img
}

struct LogsView: View {
    @EnvironmentObject var store: Store
    @State private var device = "local"
    @State private var sources: [LogSource] = []
    @State private var error: String?
    @State private var source = "devcmd"
    @State private var follow = true
    @State private var lines = 200
    @State private var session: Session?

    var body: some View {
        PageScaffold(title: "Logs", subtitle: "devcmd service, containers and user services", symbol: "text.alignleft", tint: Theme.cyan) {
            EmptyView()
        } content: {
            Card {
                FlowLayout(spacing: 12) {
                    Picker("Device", selection: $device) {
                        Text(store.state?.device.name ?? "This device").tag("local")
                        ForEach(store.peers) { Text($0.name).tag($0.slug) }
                    }
                    .frame(maxWidth: 220)
                    Picker("Log", selection: $source) {
                        ForEach(sources) { Text($0.label).tag($0.id) }
                    }
                    .frame(maxWidth: 340)
                    Toggle("Follow", isOn: $follow).toggleStyle(.checkbox)
                    Stepper("\(lines) lines", value: $lines, in: 50...5000, step: 50)
                        .font(.body.monospacedDigit())
                    PillButton(title: "Show", symbol: "play.fill", prominent: true) { start() }
                }
                if let error {
                    CalloutBanner(symbol: "exclamationmark.triangle.fill", title: error, tint: Theme.yellow)
                }
            }
            if let s = session {
                InlineSession(session: s, height: 480)
            } else {
                EmptyHint(
                    symbol: "text.alignleft",
                    title: "Choose a log source",
                    detail: "Select a device and log above, then click Show. Logs of other devices require their logs share (devcmd allow logs there)."
                )
            }
        }
        .task(id: device) { await loadSources() }
        .onDisappear { session?.stop() }
    }

    private func loadSources() async {
        let r: LogSources? = try? await CLI.query("log-sources", device)
        sources = r?.sources ?? []
        error = r?.error
        if !sources.contains(where: { $0.id == source }) { source = sources.first?.id ?? "devcmd" }
    }

    private func start() {
        session?.stop()
        var a = ["logs", source, "-n", "\(lines)"]
        if device != "local" { a += ["--on", device] }
        if follow { a.append("-f") }
        let s = Session(title: "logs", args: a, dir: nil, icon: "text.alignleft")
        session = s
        s.start()
    }
}
