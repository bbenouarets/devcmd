import AppKit
import Foundation

/// Finds and runs the devcmd binary.
enum CLI {
    /// PATH of the user's login shell – GUI apps start with a minimal PATH,
    /// but devcmd, docker, git and the toolchains live in the user's PATH.
    static let environment: [String: String] = {
        var env = ProcessInfo.processInfo.environment
        let shell = env["SHELL"] ?? "/bin/zsh"
        let p = Process()
        p.executableURL = URL(fileURLWithPath: shell)
        p.arguments = ["-l", "-c", "printf %s \"$PATH\""]
        let out = Pipe()
        p.standardOutput = out
        p.standardError = FileHandle.nullDevice
        p.standardInput = FileHandle.nullDevice
        if (try? p.run()) != nil {
            p.waitUntilExit()
            let path = String(data: out.fileHandleForReading.readDataToEndOfFile(), encoding: .utf8) ?? ""
            if !path.isEmpty { env["PATH"] = path }
        }
        let home = NSHomeDirectory()
        let extra = ["/opt/homebrew/bin", "/usr/local/bin", "\(home)/.cargo/bin", "\(home)/.local/bin"]
        env["PATH"] = ((env["PATH"] ?? "/usr/bin:/bin").split(separator: ":").map(String.init) + extra).uniqued().joined(separator: ":")
        env["TERM"] = "xterm-256color"
        env["CLICOLOR_FORCE"] = "1"
        // The app never installs the background service implicitly – it runs
        // on its own (launchd) and is managed in Settings › Background Service.
        env["DEVCMD_NO_SERVICE"] = "1"
        return env
    }()

    /// The devcmd binary: from the settings, else the first one in PATH.
    static var executable: URL? {
        if let env = ProcessInfo.processInfo.environment["DEVCMD_BIN"], FileManager.default.isExecutableFile(atPath: env) {
            return URL(fileURLWithPath: env)
        }
        if let custom = UserDefaults.standard.string(forKey: "devcmdPath"), !custom.isEmpty,
           FileManager.default.isExecutableFile(atPath: custom) {
            return URL(fileURLWithPath: custom)
        }
        for dir in (environment["PATH"] ?? "").split(separator: ":") {
            let p = "\(dir)/devcmd"
            if FileManager.default.isExecutableFile(atPath: p) { return URL(fileURLWithPath: p) }
        }
        return nil
    }

    /// A program from the user's PATH.
    static func find(_ name: String) -> URL? {
        for dir in (environment["PATH"] ?? "").split(separator: ":") {
            let p = "\(dir)/\(name)"
            if FileManager.default.isExecutableFile(atPath: p) { return URL(fileURLWithPath: p) }
        }
        return nil
    }

    struct Failure: LocalizedError {
        let message: String
        var errorDescription: String? { message }
    }

    /// Runs devcmd to the end and returns stdout (stderr in the error).
    static func output(_ args: [String], in dir: URL? = nil, input: Data? = nil) async throws -> Data {
        guard let exe = executable else {
            throw Failure(message: "devcmd not found – install it (brew install bbenouarets/tap/devcmd) or set its path in the settings")
        }
        return try await withCheckedThrowingContinuation { cont in
            DispatchQueue.global(qos: .userInitiated).async {
                let p = Process()
                p.executableURL = exe
                p.arguments = args
                var env = environment
                env["NO_COLOR"] = "1"
                env.removeValue(forKey: "CLICOLOR_FORCE")
                p.environment = env
                if let dir { p.currentDirectoryURL = dir }
                let out = Pipe(), err = Pipe()
                p.standardOutput = out
                p.standardError = err
                let inPipe = Pipe()
                p.standardInput = input == nil ? FileHandle.nullDevice : inPipe
                do { try p.run() } catch {
                    cont.resume(throwing: error)
                    return
                }
                if let input {
                    DispatchQueue.global().async {
                        try? inPipe.fileHandleForWriting.write(contentsOf: input)
                        try? inPipe.fileHandleForWriting.close()
                    }
                }
                // Read both pipes concurrently so neither fills up.
                var errData = Data()
                let group = DispatchGroup()
                group.enter()
                DispatchQueue.global().async {
                    errData = err.fileHandleForReading.readDataToEndOfFile()
                    group.leave()
                }
                let data = out.fileHandleForReading.readDataToEndOfFile()
                group.wait()
                p.waitUntilExit()
                if p.terminationStatus == 0 {
                    cont.resume(returning: data)
                } else {
                    let msg = String(data: errData, encoding: .utf8)?.strippingANSI.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
                    cont.resume(throwing: Failure(message: msg.isEmpty ? "devcmd \(args.joined(separator: " ")) failed (\(p.terminationStatus))" : msg.replacingOccurrences(of: "error: ", with: "")))
                }
            }
        }
    }

    static let decoder: JSONDecoder = {
        let d = JSONDecoder()
        d.keyDecodingStrategy = .convertFromSnakeCase
        return d
    }()

    /// `devcmd app <query> [arg]` decoded.
    static func query<T: Decodable>(_ query: String, _ arg: String? = nil, extra: [String] = [], as: T.Type = T.self) async throws -> T {
        if let fixtures = ProcessInfo.processInfo.environment["DEVCMD_FIXTURES"] {
            let data = try Data(contentsOf: URL(fileURLWithPath: fixtures).appendingPathComponent("\(query).json"))
            return try decoder.decode(T.self, from: data)
        }
        var args = ["app", query]
        if let arg { args.append(arg) }
        args += extra
        let data = try await output(args)
        return try decoder.decode(T.self, from: data)
    }

    /// Interactive commands (shell, tui, pairing in a terminal) open in Terminal.app.
    static func openInTerminal(_ args: [String], in dir: URL? = nil, title: String) {
        guard let exe = executable else { return }
        let quote = { (s: String) in "'" + s.replacingOccurrences(of: "'", with: "'\\''") + "'" }
        let path = environment["PATH"] ?? ""
        var script = "#!/bin/sh\nexport PATH=\(quote(path))\nprintf '\\033]0;%s\\007' \(quote(title))\n"
        if let dir { script += "cd \(quote(dir.path))\n" }
        script += ([exe.path] + args).map(quote).joined(separator: " ") + "\n"
        let url = FileManager.default.temporaryDirectory.appendingPathComponent("devcmd-\(UUID().uuidString.prefix(8)).command")
        do {
            try script.write(to: url, atomically: true, encoding: .utf8)
            try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: url.path)
            NSWorkspace.shared.open(url)
        } catch {
            NSSound.beep()
        }
    }
}

extension Array where Element: Hashable {
    func uniqued() -> [Element] {
        var seen = Set<Element>()
        return filter { seen.insert($0).inserted }
    }
}

extension String {
    /// Without terminal escape sequences.
    var strippingANSI: String {
        replacingOccurrences(of: "\u{1B}\\[[0-9;?]*[A-Za-z]|\u{1B}\\][^\u{07}]*\u{07}", with: "", options: .regularExpression)
    }
}
