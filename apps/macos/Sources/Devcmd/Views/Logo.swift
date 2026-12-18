import AppKit
import SwiftUI

/// The devcmd logo (assets/logo.svg): a prompt chevron whose corners are
/// devices, and a cursor – drawn on a 256-point grid.
struct LogoMark: View {
    var body: some View {
        Canvas { ctx, size in
            let k = size.width / 256
            func p(_ x: CGFloat, _ y: CGFloat) -> CGPoint { CGPoint(x: x * k, y: y * k) }
            let tile = Path(roundedRect: CGRect(origin: .zero, size: size), cornerRadius: 58 * k, style: .continuous)
            ctx.fill(tile, with: .linearGradient(Gradient(colors: [Color(hex: 0x312e81), Color(hex: 0x0b1020)]),
                                                 startPoint: .zero, endPoint: CGPoint(x: size.width, y: size.height)))
            ctx.stroke(Path(roundedRect: CGRect(origin: .zero, size: size).insetBy(dx: 1.5 * k, dy: 1.5 * k), cornerRadius: 56.5 * k, style: .continuous),
                       with: .color(.white.opacity(0.08)), lineWidth: 3 * k)
            var chevron = Path()
            chevron.move(to: p(76, 74)); chevron.addLine(to: p(150, 128)); chevron.addLine(to: p(76, 182))
            ctx.stroke(chevron, with: .color(Color(hex: 0xe0e7ff)), style: StrokeStyle(lineWidth: 16 * k, lineCap: .round, lineJoin: .round))
            let cursor = Path(roundedRect: CGRect(x: 144 * k, y: 174 * k, width: 58 * k, height: 16 * k), cornerRadius: 8 * k)
            ctx.fill(cursor, with: .linearGradient(Gradient(colors: [Color(hex: 0x22d3ee), Color(hex: 0x34d399)]),
                                                   startPoint: p(144, 0), endPoint: p(202, 0)))
            for c in [p(76, 74), p(150, 128), p(76, 182)] {
                let dot = Path(ellipseIn: CGRect(x: c.x - 17 * k, y: c.y - 17 * k, width: 34 * k, height: 34 * k))
                ctx.stroke(dot, with: .color(Color(hex: 0x1b1a4a)), lineWidth: 7 * k)
                ctx.fill(dot, with: .color(Color(hex: 0x22d3ee)))
            }
        }
    }
}

/// The logo as a macOS app icon: the tile inset on the 1024 grid with a soft shadow.
struct AppIconView: View {
    var body: some View {
        GeometryReader { g in
            let s = g.size.width
            LogoMark()
                .frame(width: s * 824 / 1024, height: s * 824 / 1024)
                .shadow(color: .black.opacity(0.3), radius: s * 10 / 1024, y: s * 10 / 1024)
                .frame(width: s, height: s)
        }
    }
}

extension Color {
    init(hex: UInt32) {
        self.init(red: Double((hex >> 16) & 0xff) / 255, green: Double((hex >> 8) & 0xff) / 255, blue: Double(hex & 0xff) / 255)
    }
}

enum AppIcon {
    @MainActor static func image(size: CGFloat) -> NSImage? {
        let r = ImageRenderer(content: AppIconView().frame(width: size, height: size))
        r.scale = 1
        return r.nsImage
    }

    /// `Devcmd --icon <dir>`: writes an .iconset for iconutil.
    @MainActor static func writeIconset(_ dir: String) {
        let base = URL(fileURLWithPath: dir)
        try? FileManager.default.createDirectory(at: base, withIntermediateDirectories: true)
        for pt in [16, 32, 128, 256, 512] {
            for scale in [1, 2] {
                let px = CGFloat(pt * scale)
                let r = ImageRenderer(content: AppIconView().frame(width: px, height: px))
                r.scale = 1
                guard let cg = r.cgImage else { continue }
                let rep = NSBitmapImageRep(cgImage: cg)
                let name = scale == 1 ? "icon_\(pt)x\(pt).png" : "icon_\(pt)x\(pt)@2x.png"
                try? rep.representation(using: .png, properties: [:])?.write(to: base.appendingPathComponent(name))
            }
        }
    }
}
