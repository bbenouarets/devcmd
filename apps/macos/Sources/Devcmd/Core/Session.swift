import Foundation
import SwiftUI

/// A devcmd command running in the terminal panel (or a view), with its output.
@MainActor
final class Session: ObservableObject, Identifiable {
    let id = UUID()
    let title: String
    let args: [String]
    let dir: URL?
    let icon: String
    /// Another program than devcmd (e.g. docker), looked up in PATH.
    let program: String?
    @Published private(set) var lines: [AttributedString] = []
    @Published private(set) var plain: [String] = []
    @Published private(set) var running = false
    @Published private(set) var exitCode: Int32? = nil
    @Published private(set) var started = Date()
    @Published private(set) var ended: Date? = nil
    /// Called with every new line (plain text), e.g. to pick up a URL.
    var onLine: ((String) -> Void)?
    /// Called when the command ended.
    var onExit: ((Int32) -> Void)?

    private var process: Process?
    private var parser = ANSIParser()
    private var pending = Data()
    private var replaceLast = false
    private let maxLines = 8000

    init(title: String, args: [String], dir: URL?, icon: String = "terminal", program: String? = nil) {
        self.title = title
        self.args = args
        self.dir = dir
        self.icon = icon
        self.program = program
    }

    var commandLine: String { (program ?? "devcmd") + " " + args.map { $0.contains(" ") ? "'\($0)'" : $0 }.joined(separator: " ") }
    var succeeded: Bool { exitCode == 0 }

    func start() {
        guard !running else { return }
        stoppedByUser = false
        guard let exe = program.map({ CLI.find($0) }) ?? CLI.executable else {
            append("\(program ?? "devcmd") not found – set its path in the settings\n")
            exitCode = 127
            return
        }
        lines = []
        plain = []
        parser = ANSIParser()
        exitCode = nil
        ended = nil
        started = Date()
        let p = Process()
        p.executableURL = exe
        p.arguments = args
        p.environment = CLI.environment
        if let dir { p.currentDirectoryURL = dir }
        let pipe = Pipe()
        p.standardOutput = pipe
        p.standardError = pipe
        p.standardInput = FileHandle.nullDevice
        pipe.fileHandleForReading.readabilityHandler = { [weak self] h in
            let data = h.availableData
            if data.isEmpty {
                h.readabilityHandler = nil
                return
            }
            Task { @MainActor in self?.receive(data) }
        }
        p.terminationHandler = { [weak self] proc in
            let code = proc.terminationStatus
            Task { @MainActor in
                // Give the reader a moment for the last output.
                try? await Task.sleep(nanoseconds: 150_000_000)
                self?.finish(code)
            }
        }
        do {
            try p.run()
            process = p
            running = true
            append("\u{1B}[2m$ \(commandLine)\u{1B}[0m\n")
        } catch {
            append("cannot start devcmd: \(error.localizedDescription)\n")
            exitCode = 127
        }
    }

    /// Ctrl-C, then terminate after 3 seconds.
    func stop() {
        stoppedByUser = true
        guard let p = process, p.isRunning else { return }
        p.interrupt()
        DispatchQueue.main.asyncAfter(deadline: .now() + 3) { [weak p] in
            if let p, p.isRunning { p.terminate() }
        }
    }

    func restart() {
        guard !running else { return }
        start()
    }

    func clear() {
        lines = []
        plain = []
    }

    private func finish(_ code: Int32) {
        if !pending.isEmpty {
            append(String(decoding: pending, as: UTF8.self) + "\n")
            pending = Data()
        }
        running = false
        exitCode = code
        ended = Date()
        process = nil
        onExit?(code)
        Session.finished?(self, code)
    }

    /// Called for every session that ends (notifications).
    static var finished: ((Session, Int32) -> Void)?

    /// Whether this session was stopped by the user (no notification then).
    var stoppedByUser = false

    private func receive(_ data: Data) {
        pending.append(data)
        // Only whole UTF-8 lines (and \r updates).
        guard let last = pending.lastIndex(where: { $0 == 0x0A || $0 == 0x0D }) else { return }
        let chunk = pending[...last]
        pending = Data(pending[(last + 1)...])
        append(String(decoding: chunk, as: UTF8.self))
    }

    private func append(_ text: String) {
        var current = ""
        for ch in text {
            if ch == "\n" || ch == "\r\n" {
                push(current)
                current = ""
                replaceLast = false
            } else if ch == "\r" {
                // Progress output: the next text replaces this line.
                if !current.isEmpty { push(current); replaceLast = true }
                current = ""
            } else {
                current.append(ch)
            }
        }
        if !current.isEmpty { push(current) }
        if lines.count > maxLines {
            lines.removeFirst(lines.count - maxLines)
            plain.removeFirst(plain.count - maxLines)
        }
    }

    private func push(_ raw: String) {
        let styled = parser.line(raw)
        let text = raw.strippingANSI
        if replaceLast, !lines.isEmpty {
            lines[lines.count - 1] = styled
            plain[plain.count - 1] = text
            replaceLast = false
        } else {
            lines.append(styled)
            plain.append(text)
        }
        onLine?(text)
    }
}
