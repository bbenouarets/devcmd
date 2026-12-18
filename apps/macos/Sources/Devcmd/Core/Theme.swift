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
    /// Grouped content (cards, tables) on the editor background.
    static let group = Color.primary.opacity(0.035)
    static let groupHover = Color.primary.opacity(0.06)
    static let groupBorder = Color.primary.opacity(0.08)
    static let rowHover = Color.primary.opacity(0.045)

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
                .fill(hover ? Theme.groupHover : Theme.group))
            .overlay(RoundedRectangle(cornerRadius: 10, style: .continuous)
                .strokeBorder(Theme.groupBorder, lineWidth: 1))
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

/// A table: a title bar with a count and actions above rows (``TableRow``).
struct TableBox<Actions: View, Content: View>: View {
    let title: String
    var symbol: String? = nil
    var tint: Color = .secondary
    var detail: String? = nil
    var count: Int? = nil
    @ViewBuilder var actions: Actions
    @ViewBuilder var content: Content

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 8) {
                if let symbol { Image(systemName: symbol).foregroundStyle(tint).frame(width: 18) }
                Text(title).font(.headline)
                if let count {
                    Text(verbatim: "\(count)")
                        .font(.caption.weight(.semibold).monospacedDigit())
                        .foregroundStyle(.secondary)
                        .padding(.horizontal, 6).padding(.vertical, 1)
                        .background(Capsule().fill(Color.primary.opacity(0.08)))
                }
                if let detail { Text(detail).font(.callout).foregroundStyle(.secondary).lineLimit(1).truncationMode(.middle) }
                Spacer(minLength: 12)
                actions.controlSize(.small)
            }
            .padding(.horizontal, 14)
            .frame(minHeight: 42)
            .background(Color.primary.opacity(0.025))
            Rectangle().fill(Theme.groupBorder).frame(height: 1)
            VStack(spacing: 0) { content }
        }
        .surface()
        .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
    }
}

extension TableBox where Actions == EmptyView {
    init(title: String, symbol: String? = nil, tint: Color = .secondary, detail: String? = nil, count: Int? = nil, @ViewBuilder content: () -> Content) {
        self.init(title: title, symbol: symbol, tint: tint, detail: detail, count: count, actions: { EmptyView() }, content: content)
    }
}

/// A row of a ``TableBox``: highlighted under the pointer, separated by a hairline.
struct TableRow<Content: View>: View {
    var last = false
    @ViewBuilder var content: Content
    @State private var hover = false

    var body: some View {
        HStack(spacing: 12) { content }
            .padding(.horizontal, 14)
            .padding(.vertical, 8)
            .frame(minHeight: 46)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(hover ? Theme.rowHover : .clear)
            .overlay(alignment: .bottom) {
                if !last { Rectangle().fill(Theme.groupBorder).frame(height: 1).padding(.leading, 14) }
            }
            .contentShape(Rectangle())
            .onHover { hover = $0 }
    }
}

/// An icon-only action in a table row.
struct RowAction: View {
    let symbol: String
    let help: String
    var role: ButtonRole? = nil
    let action: () -> Void

    var body: some View {
        Button(role: role, action: action) {
            Image(systemName: symbol).frame(width: 18, height: 18)
        }
        .buttonStyle(.borderless)
        .foregroundStyle(role == .destructive ? AnyShapeStyle(.red) : AnyShapeStyle(.secondary))
        .help(help)
    }
}

/// Primary and secondary text of a table cell.
struct CellText: View {
    let title: String
    var subtitle: String? = nil
    var mono = false
    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(title).font(mono ? .system(.body, design: .monospaced) : .body.weight(.medium)).lineLimit(1)
            if let subtitle, !subtitle.isEmpty {
                Text(subtitle).font(.subheadline).foregroundStyle(.secondary).lineLimit(1).truncationMode(.middle)
            }
        }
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
        VStack(alignment: .leading, spacing: 12) { content }
            .padding(16)
            .frame(maxWidth: .infinity, alignment: .leading)
            .surface()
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
