import AppKit
import SwiftUI

/// System colours only – the app follows the system appearance and accent colour.
enum Theme {
    static let text = Color.primary
    static let textDim = Color.secondary
    static let textFaint = Color(nsColor: .tertiaryLabelColor)
    static let accent = Color.accentColor
    static let blue = Color(nsColor: .systemBlue)
    static let green = Color(nsColor: .systemGreen)
    static let red = Color(nsColor: .systemRed)
    static let yellow = Color(nsColor: .systemOrange)
    static let magenta = Color(nsColor: .systemPurple)
    static let cyan = Color(nsColor: .systemTeal)
    static let ansiBlack = Color(nsColor: .secondaryLabelColor)

    static let separator = Color(nsColor: .separatorColor)
    static let chip = Color.secondary.opacity(0.12)
    static let selection = Color.accentColor.opacity(0.18)
    static let editorBackground = Color(nsColor: .textBackgroundColor)

    static let mono = Font.system(size: 12, design: .monospaced)
    static let monoSmall = Font.system(size: 11, design: .monospaced)
}

/// Set by `--snapshot` (rendering for design checks).
var snapshotMode = false

/// A borderless icon button, as in Xcode's bars.
struct IconButton: View {
    let symbol: String
    var help: String = ""
    var active = false
    var tint: Color? = nil
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            Image(systemName: symbol)
                .foregroundStyle(active ? AnyShapeStyle(Color.accentColor) : (tint.map { AnyShapeStyle($0) } ?? AnyShapeStyle(.secondary)))
                .frame(width: 22, height: 20)
                .contentShape(Rectangle())
        }
        .buttonStyle(.borderless)
        .help(help)
    }
}

/// A standard push button: bordered, or prominent for the main action.
struct PillButton: View {
    let title: String
    var symbol: String? = nil
    var prominent = false
    var tint: Color = .accentColor
    var disabled = false
    let action: () -> Void

    private var destructive: Bool { tint == Theme.red }

    var body: some View {
        let label = Group {
            if let symbol { Label(title, systemImage: symbol) } else { Text(title) }
        }
        if prominent {
            Button(role: destructive ? .destructive : nil, action: action) { label }
                .buttonStyle(.borderedProminent)
                .tint(tint == .accentColor ? nil : tint)
                .disabled(disabled)
        } else {
            Button(role: destructive ? .destructive : nil, action: action) { label }
                .buttonStyle(.bordered)
                .disabled(disabled)
        }
    }
}

struct StatusDot: View {
    var color: Color
    var size: CGFloat = 8
    var body: some View {
        Circle().fill(color.gradient).frame(width: size, height: size)
    }
}

/// A background for grouped content that works in light and dark mode.
struct Surface: ViewModifier {
    var hover = false
    func body(content: Content) -> some View {
        content
            .background(RoundedRectangle(cornerRadius: 10, style: .continuous)
                .fill(Color(nsColor: hover ? .tertiarySystemFill : .quaternarySystemFill)))
            .overlay(RoundedRectangle(cornerRadius: 10, style: .continuous)
                .strokeBorder(Color(nsColor: .separatorColor).opacity(0.6), lineWidth: 0.5))
    }
}

extension View {
    func surface(hover: Bool = false) -> some View { modifier(Surface(hover: hover)) }
}

/// A circular capacity gauge with a label underneath, as in Activity Monitor widgets.
struct RingGauge: View {
    let label: String
    let value: Double
    let detail: String

    var body: some View {
        VStack(spacing: 4) {
            Gauge(value: min(1, max(0, value))) {
                EmptyView()
            } currentValueLabel: {
                Text("\(Int((value * 100).rounded()))").font(.system(.callout, design: .rounded).weight(.semibold).monospacedDigit())
            }
            .gaugeStyle(.accessoryCircularCapacity)
            .tint(value > 0.9 ? .red : value > 0.7 ? .orange : .accentColor)
            .scaleEffect(0.9)
            Text(label).font(.caption.weight(.semibold)).foregroundStyle(.secondary)
            Text(detail).font(.caption.monospacedDigit()).foregroundStyle(.tertiary).lineLimit(1)
        }
        .frame(maxWidth: .infinity)
    }
}

/// A compact linear meter.
struct Meter: View {
    let label: String
    let value: Double
    let detail: String

    var body: some View {
        VStack(alignment: .leading, spacing: 3) {
            HStack {
                Text(label).font(.caption).foregroundStyle(.secondary)
                Spacer()
                Text(detail).font(.caption.monospacedDigit()).foregroundStyle(.secondary).lineLimit(1)
            }
            ProgressView(value: min(1, max(0, value)))
                .progressViewStyle(.linear)
                .tint(value > 0.9 ? .red : value > 0.7 ? .orange : .accentColor)
        }
    }
}

struct Chip: View {
    let text: String
    var color: Color = .secondary
    var symbol: String? = nil
    var body: some View {
        HStack(spacing: 3) {
            if let symbol { Image(systemName: symbol).imageScale(.small) }
            Text(text).lineLimit(1)
        }
        .font(.caption)
        .foregroundStyle(color == .secondary ? AnyShapeStyle(.secondary) : AnyShapeStyle(color))
        .padding(.horizontal, 7)
        .padding(.vertical, 2)
        .background(Capsule().fill(color == .secondary ? Color.secondary.opacity(0.12) : color.opacity(0.14)))
    }
}

/// Heading of a group of controls.
struct SectionHeader: View {
    let title: String
    var detail: String? = nil
    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 6) {
            Text(title).font(.headline)
            if let detail { Text(detail).font(.subheadline).foregroundStyle(.secondary) }
            Spacer()
        }
    }
}

/// A group box with full width, as in System Settings and Xcode inspectors.
struct Card<Content: View>: View {
    @ViewBuilder var content: Content
    var body: some View {
        GroupBox {
            VStack(alignment: .leading, spacing: 10) { content }
                .padding(6)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
    }
}

struct Field: View {
    let placeholder: String
    @Binding var text: String
    var mono = false
    var width: CGFloat? = nil

    var body: some View {
        TextField(placeholder, text: $text)
            .textFieldStyle(.roundedBorder)
            .font(mono ? .system(.body, design: .monospaced) : .body)
            .frame(width: width)
    }
}

struct EmptyHint: View {
    let symbol: String
    let title: String
    var detail: String? = nil
    var body: some View {
        ContentUnavailableView {
            Label(title, systemImage: symbol)
        } description: {
            if let detail { Text(detail) }
        }
        .frame(maxWidth: .infinity)
        .padding(.vertical, 20)
    }
}

/// A ScrollView (kept as a type so pages share one place to change it).
struct Scrolling<Content: View>: View {
    var axis: Axis.Set = .vertical
    var indicators = true
    @ViewBuilder var content: Content

    var body: some View {
        ScrollView(axis, showsIndicators: indicators) { content }
    }
}

/// A borderless pull-down menu.
struct MenuButton<Label: View, Items: View>: View {
    @ViewBuilder var items: Items
    @ViewBuilder var label: Label

    var body: some View {
        Menu { items } label: { label }
            .menuStyle(.borderlessButton)
            .menuIndicator(.hidden)
            .fixedSize()
    }
}
