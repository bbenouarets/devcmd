import AppKit
import UserNotifications

/// Native notifications: finished builds and tests, sync conflicts, devices
/// that go offline. Only in the app bundle – `swift run` has no bundle to
/// notify from. Warnings of the background service (disk, CPU) come from the
/// service itself, so they also arrive without the app.
@MainActor
final class Notifier: NSObject, UNUserNotificationCenterDelegate {
    static let shared = Notifier()

    /// Session to show when its notification is clicked.
    var openSession: ((UUID) -> Void)?
    var openPage: ((Page) -> Void)?

    private var center: UNUserNotificationCenter? {
        Bundle.main.bundlePath.hasSuffix(".app") ? UNUserNotificationCenter.current() : nil
    }

    var enabled: Bool { UserDefaults.standard.object(forKey: "notify") as? Bool ?? true }

    func setUp() {
        guard let center else { return }
        center.delegate = self
        let show = UNNotificationAction(identifier: "show", title: "Show Output", options: [.foreground])
        center.setNotificationCategories([
            UNNotificationCategory(identifier: "session", actions: [show], intentIdentifiers: []),
            UNNotificationCategory(identifier: "page", actions: [], intentIdentifiers: []),
        ])
        center.requestAuthorization(options: [.alert, .sound]) { _, _ in }
    }

    func post(_ title: String, _ body: String, category: String = "page", info: [String: String] = [:]) {
        guard enabled, let center else { return }
        let c = UNMutableNotificationContent()
        c.title = title
        c.body = body
        c.sound = .default
        c.categoryIdentifier = category
        c.userInfo = info
        center.add(UNNotificationRequest(identifier: UUID().uuidString, content: c, trigger: nil))
    }

    /// A build, test or other command ended: tell about it when it took a while
    /// or failed – unless the user looks at it right now.
    func sessionFinished(_ s: Session, _ code: Int32) {
        guard !s.stoppedByUser else { return }
        let took = (s.ended ?? Date()).timeIntervalSince(s.started)
        let watching = NSApp.isActive && NSApp.keyWindow != nil
        // Short commands while the window is in front need no notification.
        if took < 30 && (watching || code == 0) { return }
        let secs = took < 60 ? String(format: "%.0f s", took) : String(format: "%d:%02d min", Int(took) / 60, Int(took) % 60)
        post(code == 0 ? "✓ \(s.title) succeeded" : "✗ \(s.title) failed",
             code == 0 ? "Finished after \(secs)" : "Exit code \(code) after \(secs)",
             category: "session", info: ["session": s.id.uuidString])
    }

    nonisolated func userNotificationCenter(_ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse, withCompletionHandler done: @escaping () -> Void) {
        let info = response.notification.request.content.userInfo
        Task { @MainActor in
            NSApp.activate(ignoringOtherApps: true)
            if let id = (info["session"] as? String).flatMap(UUID.init(uuidString:)) {
                self.openSession?(id)
            } else if let page = info["page"] as? String {
                if page == "vaults" { self.openPage?(.vaults) }
                else if page.hasPrefix("device:") { self.openPage?(.device(String(page.dropFirst(7)))) }
                else { self.openPage?(.dashboard) }
            }
            done()
        }
    }

    nonisolated func userNotificationCenter(_ center: UNUserNotificationCenter, willPresent notification: UNNotification, withCompletionHandler done: @escaping (UNNotificationPresentationOptions) -> Void) {
        done([.banner, .sound])
    }
}
