import AppKit
import SwiftUI

/// Colours of the dark, translucent look (sidebar and panels over the desktop).
enum Theme {
    static let text = Color(red: 0.86, green: 0.88, blue: 0.93)
    static let textDim = Color(red: 0.55, green: 0.58, blue: 0.66)
    static let textFaint = Color(red: 0.40, green: 0.43, blue: 0.50)
    static let accent = Color(red: 0.49, green: 0.64, blue: 0.97)
    static let blue = Color(red: 0.49, green: 0.64, blue: 0.97)
    static let green = Color(red: 0.55, green: 0.80, blue: 0.53)
    static let red = Color(red: 0.95, green: 0.47, blue: 0.53)
    static let yellow = Color(red: 0.89, green: 0.73, blue: 0.43)
    static let magenta = Color(red: 0.76, green: 0.58, blue: 0.95)
    static let cyan = Color(red: 0.49, green: 0.81, blue: 0.86)
    static let ansiBlack = Color(red: 0.30, green: 0.32, blue: 0.38)

    /// Panels (sidebar, editor, terminal) on top of the window's material.
    static let panel = Color(red: 0.10, green: 0.11, blue: 0.14).opacity(0.55)
    static let panelStrong = Color(red: 0.08, green: 0.09, blue: 0.11).opacity(0.72)
    static let rowHover = Color.white.opacity(0.05)
    static let selection = Color(red: 0.32, green: 0.42, blue: 0.70).opacity(0.38)
    static let separator = Color.white.opacity(0.07)
    static let chip = Color.white.opacity(0.07)

    static let mono = Font.system(size: 12.5, design: .monospaced)
    static let monoSmall = Font.system(size: 11.5, design: .monospaced)
}

/// NSVisualEffectView behind the window: the desktop shines through, blurred.
struct VisualEffect: NSViewRepresentable {
    var material: NSVisualEffectView.Material = .underWindowBackground
    var blending: NSVisualEffectView.BlendingMode = .behindWindow

    func makeNSView(context: Context) -> NSVisualEffectView {
        let v = NSVisualEffectView()
        v.material = material
        v.blendingMode = blending
        v.state = .active
        v.isEmphasized = true
        return v
    }

    func updateNSView(_ v: NSVisualEffectView, context: Context) {
        v.material = material
        v.blendingMode = blending
    }
}

/// Makes the hosting window transparent with a hidden title bar.
struct WindowStyler: NSViewRepresentable {
    func makeNSView(context: Context) -> NSView {
        let v = StylerView()
        return v
    }

    func updateNSView(_ nsView: NSView, context: Context) {}

    final class StylerView: NSView {
        override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            guard let w = window else { return }
            w.titlebarAppearsTransparent = true
            w.titleVisibility = .hidden
            w.styleMask.insert(.fullSizeContentView)
            w.isOpaque = false
            w.backgroundColor = .clear
            w.isMovableByWindowBackground = true
            w.appearance = NSAppearance(named: .darkAqua)
            w.toolbar = nil
        }
    }
}

extension View {
    /// A rounded, translucent panel like the sidebar and editor of the window.
    func panel(_ fill: Color = Theme.panel, radius: CGFloat = 12) -> some View {
        background(
            RoundedRectangle(cornerRadius: radius, style: .continuous)
                .fill(fill)
                .overlay(RoundedRectangle(cornerRadius: radius, style: .continuous).strokeBorder(Color.white.opacity(0.06), lineWidth: 1))
        )
        .clipShape(RoundedRectangle(cornerRadius: radius, style: .continuous))
    }
}

/// A small icon button as in the window's toolbars.
struct IconButton: View {
    let symbol: String
    var help: String = ""
    var active = false
    var tint: Color = Theme.textDim
    let action: () -> Void
    @State private var hover = false

    var body: some View {
        Button(action: action) {
            Image(systemName: symbol)
                .font(.system(size: 13, weight: .regular))
                .foregroundStyle(active ? Theme.text : (hover ? Theme.text : tint))
                .frame(width: 28, height: 26)
                .background(RoundedRectangle(cornerRadius: 7).fill(active ? Color.white.opacity(0.10) : (hover ? Theme.rowHover : .clear)))
        }
        .buttonStyle(.plain)
        .onHover { hover = $0 }
        .help(help)
    }
}

/// A pill-shaped action button.
struct PillButton: View {
    let title: String
    var symbol: String? = nil
    var prominent = false
    var tint: Color = Theme.accent
    var disabled = false
    let action: () -> Void
    @State private var hover = false

    var body: some View {
        Button(action: action) {
            HStack(spacing: 6) {
                if let symbol { Image(systemName: symbol).font(.system(size: 11.5, weight: .semibold)) }
                Text(title).font(.system(size: 12.5, weight: prominent ? .semibold : .medium))
            }
            .padding(.horizontal, 11)
            .padding(.vertical, 6)
            .foregroundStyle(prominent ? Color.white : (disabled ? Theme.textFaint : Theme.text))
            .background(
                Capsule().fill(prominent ? tint.opacity(hover ? 0.95 : 0.8) : Color.white.opacity(hover ? 0.12 : 0.07))
            )
            .overlay(Capsule().strokeBorder(Color.white.opacity(prominent ? 0.15 : 0.06)))
        }
        .buttonStyle(.plain)
        .disabled(disabled)
        .onHover { hover = $0 }
    }
}

struct StatusDot: View {
    var color: Color
    var size: CGFloat = 7
    var body: some View {
        Circle().fill(color).frame(width: size, height: size)
            .shadow(color: color.opacity(0.6), radius: 3)
    }
}

/// A thin load bar.
struct Meter: View {
    let label: String
    let value: Double
    let detail: String

    var color: Color {
        value > 0.9 ? Theme.red : value > 0.7 ? Theme.yellow : Theme.green
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 4) {
                Text(label).font(.system(size: 10, weight: .semibold)).foregroundStyle(Theme.textFaint).fixedSize()
                Spacer(minLength: 2)
                Text(detail).font(.system(size: 11, design: .monospaced)).foregroundStyle(Theme.textDim).lineLimit(1).minimumScaleFactor(0.75)
            }
            GeometryReader { g in
                ZStack(alignment: .leading) {
                    Capsule().fill(Color.white.opacity(0.07))
                    Capsule().fill(color.gradient).frame(width: max(3, g.size.width * min(1, value)))
                }
            }
            .frame(height: 5)
        }
    }
}

struct Chip: View {
    let text: String
    var color: Color = Theme.textDim
    var symbol: String? = nil
    var body: some View {
        HStack(spacing: 4) {
            if let symbol { Image(systemName: symbol).font(.system(size: 9.5)) }
            Text(text).lineLimit(1)
        }
        .font(.system(size: 11))
        .foregroundStyle(color)
        .padding(.horizontal, 7)
        .padding(.vertical, 3)
        .background(Capsule().fill(Theme.chip))
    }
}

/// Section heading inside a view.
struct SectionHeader: View {
    let title: String
    var detail: String? = nil
    var body: some View {
        HStack(alignment: .firstTextBaseline) {
            Text(title.uppercased()).font(.system(size: 10.5, weight: .semibold)).tracking(0.6).foregroundStyle(Theme.textFaint)
            if let detail { Text(detail).font(.system(size: 11)).foregroundStyle(Theme.textFaint) }
            Spacer()
        }
        .padding(.top, 6)
    }
}

/// A card for content blocks.
struct Card<Content: View>: View {
    @ViewBuilder var content: Content
    var body: some View {
        VStack(alignment: .leading, spacing: 10) { content }
            .padding(14)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(RoundedRectangle(cornerRadius: 10, style: .continuous).fill(Color.white.opacity(0.04)))
            .overlay(RoundedRectangle(cornerRadius: 10, style: .continuous).strokeBorder(Color.white.opacity(0.06)))
    }
}

/// Text field in the window's style.
struct Field: View {
    let placeholder: String
    @Binding var text: String
    var mono = false
    var width: CGFloat? = nil

    var body: some View {
        TextField(placeholder, text: $text)
            .textFieldStyle(.plain)
            .font(mono ? Theme.mono : .system(size: 12.5))
            .foregroundStyle(Theme.text)
            .padding(.horizontal, 9)
            .padding(.vertical, 6)
            .frame(width: width)
            .background(RoundedRectangle(cornerRadius: 7).fill(Color.black.opacity(0.25)))
            .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.white.opacity(0.08)))
    }
}

struct EmptyHint: View {
    let symbol: String
    let title: String
    var detail: String? = nil
    var body: some View {
        VStack(spacing: 8) {
            Image(systemName: symbol).font(.system(size: 26, weight: .light)).foregroundStyle(Theme.textFaint)
            Text(title).font(.system(size: 13, weight: .medium)).foregroundStyle(Theme.textDim)
            if let detail {
                Text(detail).font(.system(size: 11.5)).foregroundStyle(Theme.textFaint).multilineTextAlignment(.center).frame(maxWidth: 360)
            }
        }
        .frame(maxWidth: .infinity)
        .padding(.vertical, 30)
    }
}

/// A ScrollView – except in snapshot rendering, where scroll views stay empty.
struct Scrolling<Content: View>: View {
    var axis: Axis.Set = .vertical
    var indicators = true
    @ViewBuilder var content: Content

    var body: some View {
        if snapshotMode {
            if axis == .horizontal {
                HStack(spacing: 0) { content; Spacer(minLength: 0) }
            } else {
                VStack(spacing: 0) { content; Spacer(minLength: 0) }
            }
        } else {
            ScrollView(axis, showsIndicators: indicators) { content }
        }
    }
}

/// A menu; in snapshots only its label (menus render as placeholders there).
struct MenuButton<Label: View, Items: View>: View {
    @ViewBuilder var items: Items
    @ViewBuilder var label: Label

    var body: some View {
        if snapshotMode {
            label
        } else {
            Menu { items } label: { label }
                .menuStyle(.borderlessButton)
                .menuIndicator(.hidden)
                .fixedSize()
        }
    }
}
