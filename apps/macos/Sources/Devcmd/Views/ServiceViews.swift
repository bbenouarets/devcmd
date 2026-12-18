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
        PageScaffold(title: "Docker", subtitle: "containers on this device and connected engines", symbol: "cube.box", tint: Theme.cyan) {
            if loading { ProgressView().controlSize(.small) }
            PillButton(title: "Reload", symbol: "arrow.clockwise") { Task { await load() } }
        } content: {
            engines
            if let errors = list?.errors, !errors.isEmpty {
                ForEach(errors, id: \.self) { Text($0).font(.system(size: 12)).foregroundStyle(Theme.yellow) }
            }
            let groups = Dictionary(grouping: list?.containers ?? [], by: { "\($0.device)\u{1}\($0.project)" })
            ForEach(groups.keys.sorted(), id: \.self) { key in
                let items = groups[key] ?? []
                containerGroup(items)
            }
            if (list?.containers.isEmpty ?? false) && !loading {
                EmptyHint(symbol: "shippingbox", title: "No containers", detail: "Connect another device's engine above to see its containers here.")
            }
            compose
            images
        }
        .task { await load() }
    }

    private var engines: some View {
        Card {
            SectionHeader(title: "Engines of other devices")
            if store.peers.isEmpty { Text("No paired devices.").font(.system(size: 12)).foregroundStyle(Theme.textFaint) }
            ForEach(store.peers) { p in
                let connected = store.state?.dockerConnected.contains(p.slug) ?? false
                HStack(spacing: 8) {
                    StatusDot(color: connected ? Theme.green : Theme.textFaint, size: 6)
                    Text(p.name).font(.system(size: 12.5)).foregroundStyle(Theme.text)
                    if connected { Text("docker --context \(p.slug)").font(Theme.monoSmall).foregroundStyle(Theme.textDim) }
                    Spacer()
                    if connected {
                        PillButton(title: "Disconnect", symbol: "minus.circle") {
                            Task { await store.quick(["docker", "disconnect", p.slug]); await load() }
                        }
                    } else {
                        PillButton(title: "Connect", symbol: "plus.circle") {
                            Task { await store.quick(["docker", "connect", p.slug], success: "docker --context \(p.slug) now uses \(p.name)'s engine"); await load() }
                        }
                    }
                }
            }
        }
    }

    private func containerGroup(_ items: [Container]) -> some View {
        let first = items[0]
        return VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 8) {
                Image(systemName: first.project.isEmpty ? "cube" : "square.stack.3d.up").foregroundStyle(Theme.cyan)
                Text(first.project.isEmpty ? "Containers" : first.project).font(.system(size: 13, weight: .semibold)).foregroundStyle(Theme.text)
                Text(first.device).font(.system(size: 11.5)).foregroundStyle(Theme.textDim)
                Spacer()
                if !first.project.isEmpty {
                    PillButton(title: "Start", symbol: "play") { compose(first, ["start"]) }
                    PillButton(title: "Stop", symbol: "stop") { compose(first, ["stop"]) }
                    PillButton(title: "Down", symbol: "trash", tint: Theme.red) {
                        if store.confirm("docker compose down \(first.project)?", "Removes the project's containers and networks on \(first.device).", button: "Down") {
                            compose(first, ["down"])
                        }
                    }
                }
            }
            .padding(10)
            ForEach(items) { c in
                Divider().overlay(Theme.separator)
                HStack(spacing: 10) {
                    StatusDot(color: c.running ? Theme.green : Theme.textFaint, size: 7)
                    VStack(alignment: .leading, spacing: 1) {
                        Text(c.name).font(.system(size: 12.5, weight: .medium)).foregroundStyle(Theme.text)
                        Text("\(c.image) · \(c.status)").font(.system(size: 11)).foregroundStyle(Theme.textDim).lineLimit(1)
                    }
                    Spacer()
                    if !c.ports.isEmpty { Text(c.ports).font(Theme.monoSmall).foregroundStyle(Theme.cyan).lineLimit(1).frame(maxWidth: 220, alignment: .trailing) }
                    MenuButton {
                        if c.running {
                            Button("Stop") { docker(c, ["stop", c.id]) }
                            Button("Restart") { docker(c, ["restart", c.id]) }
                        } else {
                            Button("Start") { docker(c, ["start", c.id]) }
                        }
                        Button("Logs (follow)") { docker(c, ["logs", "-f", "--tail", "200", c.id], reload: false) }
                        Button("Shell in container (Terminal)") {
                            var a = ["docker"]
                            if let h = c.host { a += ["-H", "unix://\(h)"] }
                            a += ["exec", "-it", c.id, "sh"]
                            openRawTerminal(a, title: c.name)
                        }
                        Divider()
                        Button("Database snapshot…") { store.open(.databases) }
                        Divider()
                        Button("Remove", role: .destructive) {
                            if store.confirm("Remove \(c.name)?", "docker rm -f on \(c.device).", button: "Remove") { docker(c, ["rm", "-f", c.id]) }
                        }
                    } label: {
                        Image(systemName: "ellipsis.circle").foregroundStyle(Theme.textDim)
                    }
                    
                }
                .padding(.horizontal, 10)
                .padding(.vertical, 7)
            }
        }
        .background(RoundedRectangle(cornerRadius: 10).fill(Color.white.opacity(0.035)))
        .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(Color.white.opacity(0.06)))
    }

    private var compose: some View {
        Card {
            SectionHeader(title: "Compose with the project's files")
            Text("devcmd compose sends the project to the device first, so relative bind mounts work there.").font(.system(size: 11.5)).foregroundStyle(Theme.textDim)
            HStack(spacing: 8) {
                DevicePicker(selection: $composeOn)
                Field(placeholder: "up -d", text: $composeArgs, mono: true, width: 200)
                PillButton(title: "docker compose", symbol: "play.fill", prominent: true, disabled: store.project == nil) {
                    store.run("compose \(composeArgs)", ["compose"] + onArgs(composeOn) + shellWords(composeArgs), icon: "square.stack.3d.up")
                }
            }
            if store.project == nil { Text("Open a project first.").font(.system(size: 11)).foregroundStyle(Theme.textFaint) }
        }
    }

    private var images: some View {
        Card {
            SectionHeader(title: "Move images without a registry")
            HStack(spacing: 8) {
                Field(placeholder: "myapp:dev postgres:17", text: $imageNames, mono: true)
                DevicePicker(selection: $imageDevice, label: "device", allowDefault: false)
            }
            HStack(spacing: 8) {
                PillButton(title: "Push there", symbol: "arrow.up.circle", disabled: imageDevice.isEmpty || imageNames.isEmpty) {
                    store.run("image push", ["image", "push"] + shellWords(imageNames) + ["--to", imageDevice], icon: "arrow.up.circle")
                }
                PillButton(title: "Pull here", symbol: "arrow.down.circle", disabled: imageDevice.isEmpty || imageNames.isEmpty) {
                    store.run("image pull", ["image", "pull"] + shellWords(imageNames) + ["--from", imageDevice], icon: "arrow.down.circle")
                }
            }
        }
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
    @State private var source = ""
    @State private var target = ""
    @State private var database = ""

    var body: some View {
        PageScaffold(title: "Databases", subtitle: "Postgres, MySQL/MariaDB and MongoDB in containers", symbol: "cylinder.split.1x2", tint: Theme.cyan) {
            PillButton(title: "Reload", symbol: "arrow.clockwise") { Task { list = try? await CLI.query("containers") } }
        } content: {
            Card {
                SectionHeader(title: "Containers")
                FormRow(label: "From") { picker($source) }
                FormRow(label: "To") { picker($target) }
                FormRow(label: "Database") { Field(placeholder: "all databases", text: $database, mono: true, width: 220) }
            }
            Card {
                SectionHeader(title: "Actions")
                HStack(spacing: 8) {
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
                Text("Credentials come from the container's environment (POSTGRES_USER, MYSQL_ROOT_PASSWORD, …). Containers on other devices need their Docker share.")
                    .font(.system(size: 11.5)).foregroundStyle(Theme.textFaint)
            }
        }
        .task { list = try? await CLI.query("containers") }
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
        PageScaffold(title: "Ports", subtitle: "dev servers here and on other devices", symbol: "dot.radiowaves.left.and.right", tint: Theme.cyan) {
            Toggle("All listeners", isOn: $showAll).toggleStyle(.checkbox).font(.system(size: 12))
            if loading { ProgressView().controlSize(.small) }
            PillButton(title: "Reload", symbol: "arrow.clockwise") { Task { await load() } }
        } content: {
            if let url = exposeURL, let s = exposeSession, s.running {
                exposeCard(url, s)
            }
            ForEach(list?.errors ?? [], id: \.self) { Text($0).font(.system(size: 12)).foregroundStyle(Theme.yellow) }
            let rows = (list?.ports ?? []).filter { showAll || $0.dev }
            let groups = Dictionary(grouping: rows, by: \.device)
            ForEach(groups.keys.sorted(), id: \.self) { dev in
                VStack(alignment: .leading, spacing: 0) {
                    HStack {
                        Text(dev).font(.system(size: 13, weight: .semibold)).foregroundStyle(Theme.text)
                        Spacer()
                        if let slug = groups[dev]?.first?.slug {
                            PillButton(title: "Auto-forward dev servers", symbol: "arrow.triangle.branch") {
                                store.run("forward --auto \(slug)", ["forward", "--on", slug, "--auto"], icon: "arrow.left.arrow.right")
                            }
                        }
                    }
                    .padding(10)
                    ForEach(groups[dev] ?? []) { l in
                        Divider().overlay(Theme.separator)
                        HStack(spacing: 10) {
                            Text(verbatim: ":\(l.port)").font(.system(size: 13, weight: .semibold, design: .monospaced)).foregroundStyle(Theme.cyan).frame(width: 70, alignment: .leading)
                            VStack(alignment: .leading, spacing: 1) {
                                Text(l.what).font(.system(size: 12.5)).foregroundStyle(Theme.text)
                                if let d = l.dir { Text(d).font(.system(size: 11)).foregroundStyle(Theme.textFaint).lineLimit(1).truncationMode(.middle) }
                            }
                            Spacer()
                            if l.localOnly { Chip(text: "localhost only") }
                            if l.slug == nil {
                                PillButton(title: "Open", symbol: "safari") { NSWorkspace.shared.open(URL(string: "http://localhost:\(l.port)")!) }
                                PillButton(title: "Share with QR", symbol: "qrcode") { expose(l.port) }
                            } else if let slug = l.slug {
                                PillButton(title: "Forward here", symbol: "arrow.down.right.circle") {
                                    let s = store.run("forward \(slug):\(l.port)", ["forward", "--on", slug, "\(l.port)"], icon: "arrow.left.arrow.right")
                                    s.onLine = { line in
                                        if line.contains("localhost:\(l.port)") {
                                            NSWorkspace.shared.open(URL(string: "http://localhost:\(l.port)")!)
                                            s.onLine = nil
                                        }
                                    }
                                }
                            }
                        }
                        .padding(.horizontal, 10)
                        .padding(.vertical, 7)
                    }
                }
                .background(RoundedRectangle(cornerRadius: 10).fill(Color.white.opacity(0.035)))
                .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(Color.white.opacity(0.06)))
            }
            if rows.isEmpty && !loading {
                EmptyHint(symbol: "antenna.radiowaves.left.and.right.slash", title: "No dev servers running", detail: "Vite, Next.js, Django, Rails, Docker containers … appear here as they start.")
            }
        }
        .task { await load() }
    }

    private func exposeCard(_ url: String, _ s: Session) -> some View {
        Card {
            HStack(alignment: .top, spacing: 16) {
                if let img = qrImage(url) {
                    Image(nsImage: img).interpolation(.none).resizable().frame(width: 150, height: 150)
                        .padding(8).background(RoundedRectangle(cornerRadius: 8).fill(.white))
                }
                VStack(alignment: .leading, spacing: 8) {
                    Text("Reachable in the local network").font(.system(size: 13, weight: .semibold)).foregroundStyle(Theme.text)
                    Text(url).font(.system(size: 15, weight: .medium, design: .monospaced)).foregroundStyle(Theme.cyan).textSelection(.enabled)
                    Text("Scan it with your phone. Everyone in this network can open it until it ends.").font(.system(size: 11.5)).foregroundStyle(Theme.textDim)
                    PillButton(title: "End now", symbol: "stop.fill", tint: Theme.red) { s.stop() }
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
    @State private var filter = ""

    var body: some View {
        PageScaffold(title: "Logs", subtitle: "devcmd service, containers and user services", symbol: "text.alignleft", tint: Theme.cyan) {
            EmptyView()
        } content: {
            Card {
                HStack(spacing: 12) {
                    Picker("Device", selection: $device) {
                        Text(store.state?.device.name ?? "This device").tag("local")
                        ForEach(store.peers) { Text($0.name).tag($0.slug) }
                    }
                    .frame(maxWidth: 240)
                    Picker("Log", selection: $source) {
                        ForEach(sources) { Text($0.label).tag($0.id) }
                    }
                    .frame(maxWidth: 380)
                    Toggle("Follow", isOn: $follow).toggleStyle(.checkbox)
                    Stepper("\(lines) lines", value: $lines, in: 50...5000, step: 50).font(.system(size: 12)).foregroundStyle(Theme.text)
                    PillButton(title: "Show", symbol: "play.fill", prominent: true) { start() }
                }
                if let error { Text(error).font(.system(size: 12)).foregroundStyle(Theme.yellow) }
            }
            if let s = session {
                InlineSession(session: s, height: 460)
            } else {
                EmptyHint(symbol: "text.alignleft", title: "Choose a log", detail: "Logs of other devices need their logs share (devcmd allow logs there).")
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
