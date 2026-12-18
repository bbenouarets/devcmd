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
    static let canvasBackground = Color(nsColor: .windowBackgroundColor)
    static let editorBackground = Color(nsColor: .textBackgroundColor)
    /// Grouped content (cards, tables) on the canvas background.
    static let group = Color.primary.opacity(0.035)
    static let groupHover = Color.primary.opacity(0.06)
    static let groupBorder = Color.primary.opacity(0.09)
    static let rowHover = Color.primary.opacity(0.045)

    static let mono = Font.system(size: 12, design: .monospaced)
    static let monoSmall = Font.system(size: 11, design: .monospaced)
}

/// Set by `--snapshot` (rendering for design checks).
var snapshotMode = false

func plural(_ count: Int, _ singular: String, _ pluralForm: String? = nil) -> String {
    "\(count) \(count == 1 ? singular : (pluralForm ?? singular + "s"))"
}

/// A borderless icon button with a subtle hover pill, as in Xcode's bars.
struct IconButton: View {
    let symbol: String
    var help: String = ""
    var active = false
    var tint: Color? = nil
    var size: CGFloat = 24
    let action: () -> Void
    @State private var hover = false

    var body: some View {
        Button(action: action) {
            Image(systemName: symbol)
                .foregroundStyle(foreground)
                .frame(width: size, height: max(22, size - 2))
                .background(
                    RoundedRectangle(cornerRadius: 5, style: .continuous)
                        .fill(hover ? Color.primary.opacity(0.08) : (active ? Color.accentColor.opacity(0.12) : .clear))
                )
                .contentShape(Rectangle())
        }
        .buttonStyle(.borderless)
        .onHover { hover = $0 }
        .help(help)
        .accessibilityLabel(help.isEmpty ? symbol : help)
    }

    private var foreground: AnyShapeStyle {
        if active { return AnyShapeStyle(Color.accentColor) }
        if let tint { return AnyShapeStyle(tint) }
        return hover ? AnyShapeStyle(.primary) : AnyShapeStyle(.secondary)
    }
}

/// Copies a string to the pasteboard and briefly confirms with a checkmark.
struct CopyButton: View {
    let text: String
    var help: String = "Copy"
    @State private var copied = false

    var body: some View {
        IconButton(symbol: copied ? "checkmark" : "doc.on.doc", help: copied ? "Copied" : help, tint: copied ? Theme.green : nil) {
            NSPasteboard.general.clearContents()
            NSPasteboard.general.setString(text, forType: .string)
            copied = true
            DispatchQueue.main.asyncAfter(deadline: .now() + 1.4) { copied = false }
        }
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
        Circle()
            .fill(color.gradient)
            .frame(width: size, height: size)
            .accessibilityHidden(true)
    }
}

/// A tinted SF Symbol inside a rounded square, as in System Settings and Xcode.
struct IconWell: View {
    let symbol: String
    var tint: Color = .accentColor
    var size: CGFloat = 32

    var body: some View {
        Image(systemName: symbol)
            .font(.system(size: size * 0.48, weight: .medium))
            .foregroundStyle(tint)
            .frame(width: size, height: size)
            .background(
                RoundedRectangle(cornerRadius: size * 0.24, style: .continuous)
                    .fill(tint.opacity(0.13))
            )
            .overlay(
                RoundedRectangle(cornerRadius: size * 0.24, style: .continuous)
                    .strokeBorder(tint.opacity(0.18), lineWidth: 0.5)
            )
            .accessibilityHidden(true)
    }
}

/// A native elevated surface for grouped cards and tables in both light and dark mode.
struct Surface: ViewModifier {
    @Environment(\.colorScheme) private var scheme
    var hover = false
    var cornerRadius: CGFloat = 10

    func body(content: Content) -> some View {
        let shape = RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
        content
            .background(shape.fill(fillColor))
            .overlay(shape.strokeBorder(borderColor, lineWidth: scheme == .dark ? 0.8 : 0.75))
            .shadow(color: scheme == .light ? Color.black.opacity(hover ? 0.08 : 0.04) : .clear,
                    radius: hover ? 4 : 1.5, y: 1)
            .animation(.easeOut(duration: 0.14), value: hover)
    }

    private var fillColor: Color {
        if scheme == .dark {
            return Color.white.opacity(hover ? 0.07 : 0.045)
        } else {
            return Color(nsColor: .controlBackgroundColor)
        }
    }

    private var borderColor: Color {
        if scheme == .dark {
            return Color.white.opacity(hover ? 0.17 : 0.09)
        } else {
            return hover ? Color.accentColor.opacity(0.4) : Color(nsColor: .separatorColor).opacity(0.65)
        }
    }
}

extension View {
    func surface(hover: Bool = false, cornerRadius: CGFloat = 10) -> some View {
        modifier(Surface(hover: hover, cornerRadius: cornerRadius))
    }
}

/// A circular capacity gauge with a label underneath, as in Activity Monitor widgets.
struct RingGauge: View {
    let label: String
    let value: Double
    let detail: String

    private var clamped: Double { min(1, max(0, value)) }
    private var percent: Int { Int((clamped * 100).rounded()) }
    private var tint: Color { clamped > 0.9 ? .red : clamped > 0.7 ? .orange : .accentColor }

    var body: some View {
        VStack(spacing: 4) {
            Gauge(value: clamped) {
                EmptyView()
            } currentValueLabel: {
                Text("\(percent)%")
                    .font(.system(size: 12, weight: .semibold, design: .rounded).monospacedDigit())
                    .minimumScaleFactor(0.65)
                    .lineLimit(1)
            }
            .gaugeStyle(.accessoryCircularCapacity)
            .tint(tint)
            .scaleEffect(0.92)
            Text(label)
                .font(.caption.weight(.semibold))
                .foregroundStyle(.primary)
            Text(detail)
                .font(.caption.monospacedDigit())
                .foregroundStyle(.secondary)
                .lineLimit(1)
        }
        .frame(maxWidth: .infinity)
        .help("\(label): \(percent)% (\(detail))")
        .accessibilityElement(children: .combine)
        .accessibilityLabel("\(label) \(percent) percent, \(detail)")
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
                if let symbol {
                    Image(systemName: symbol)
                        .foregroundStyle(tint)
                        .frame(width: 18)
                        .accessibilityHidden(true)
                }
                Text(title).font(.headline)
                if let count {
                    Text(verbatim: "\(count)")
                        .font(.caption.weight(.semibold).monospacedDigit())
                        .foregroundStyle(.secondary)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 1.5)
                        .background(Capsule().fill(Color.primary.opacity(0.075)))
                }
                if let detail {
                    Text(detail)
                        .font(.callout)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                        .truncationMode(.middle)
                }
                Spacer(minLength: 12)
                actions.controlSize(.small)
            }
            .padding(.horizontal, 14)
            .frame(minHeight: 38)
            .background(Color.primary.opacity(0.025))
            Divider()
            VStack(spacing: 0) { content }
        }
        .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
        .surface()
    }
}

extension TableBox where Actions == EmptyView {
    init(title: String, symbol: String? = nil, tint: Color = .secondary, detail: String? = nil, count: Int? = nil, @ViewBuilder content: () -> Content) {
        self.init(title: title, symbol: symbol, tint: tint, detail: detail, count: count, actions: { EmptyView() }, content: content)
    }
}

/// Column header row inside a ``TableBox``.
struct TableHeaderRow<Content: View>: View {
    @ViewBuilder var content: Content

    var body: some View {
        HStack(spacing: 12) { content }
            .font(.caption.weight(.semibold))
            .foregroundStyle(.secondary)
            .padding(.horizontal, 14)
            .padding(.vertical, 6)
            .frame(minHeight: 28)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Color.primary.opacity(0.02))
            .overlay(alignment: .bottom) { Divider() }
    }
}

/// A row of a ``TableBox``: highlighted under the pointer, separated by a hairline.
struct TableRow<Content: View>: View {
    var last = false
    var compact = false
    @ViewBuilder var content: Content
    @State private var hover = false

    var body: some View {
        HStack(spacing: 12) { content }
            .padding(.horizontal, 14)
            .padding(.vertical, compact ? 5 : 8)
            .frame(minHeight: compact ? 34 : 44)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(hover ? Theme.rowHover : .clear)
            .overlay(alignment: .bottom) {
                if !last { Divider().padding(.leading, 14) }
            }
            .contentShape(Rectangle())
            .onHover { hover = $0 }
    }
}

/// An icon-only action in a table row with a uniform hit target and hover highlight.
struct RowAction: View {
    let symbol: String
    let help: String
    var role: ButtonRole? = nil
    let action: () -> Void
    @State private var hover = false

    var body: some View {
        Button(role: role, action: action) {
            Image(systemName: symbol)
                .frame(width: 24, height: 24)
                .background(
                    RoundedRectangle(cornerRadius: 5, style: .continuous)
                        .fill(hover ? (role == .destructive ? Color.red.opacity(0.14) : Color.primary.opacity(0.08)) : .clear)
                )
                .contentShape(Rectangle())
        }
        .buttonStyle(.borderless)
        .foregroundStyle(role == .destructive ? AnyShapeStyle(.red) : (hover ? AnyShapeStyle(.primary) : AnyShapeStyle(.secondary)))
        .onHover { hover = $0 }
        .help(help)
        .accessibilityLabel(help)
    }
}

/// Keeps trailing table columns aligned when an optional ``RowAction`` is absent on a row.
struct RowActionPlaceholder: View {
    var body: some View {
        Color.clear
            .frame(width: 24, height: 24)
            .accessibilityHidden(true)
    }
}

/// Primary and secondary text of a table cell.
struct CellText: View {
    let title: String
    var subtitle: String? = nil
    var mono = false

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(title)
                .font(mono ? .system(.body, design: .monospaced) : .body.weight(.medium))
                .lineLimit(1)
                .truncationMode(.tail)
            if let subtitle, !subtitle.isEmpty {
                Text(subtitle)
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .truncationMode(.middle)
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

    private var neutral: Bool { color == .secondary }

    var body: some View {
        HStack(spacing: 3.5) {
            if let symbol { Image(systemName: symbol).imageScale(.small) }
            Text(text).lineLimit(1)
        }
        .font(.caption.weight(.medium))
        .foregroundStyle(neutral ? AnyShapeStyle(.secondary) : AnyShapeStyle(color))
        .padding(.horizontal, 7.5)
        .padding(.vertical, 2.5)
        .background(Capsule().fill(neutral ? Color.primary.opacity(0.06) : color.opacity(0.13)))
        .overlay(Capsule().strokeBorder(neutral ? Color.primary.opacity(0.08) : color.opacity(0.22), lineWidth: 0.5))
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

/// An inline callout banner for notices, warnings or hints.
struct CalloutBanner<Trailing: View>: View {
    let symbol: String
    let title: String
    var detail: String? = nil
    var tint: Color = .accentColor
    @ViewBuilder var trailing: Trailing

    var body: some View {
        HStack(spacing: 12) {
            Image(systemName: symbol)
                .font(.system(size: 16, weight: .medium))
                .foregroundStyle(tint)
                .frame(width: 20)
            VStack(alignment: .leading, spacing: 2) {
                Text(title).font(.callout.weight(.medium)).foregroundStyle(.primary)
                if let detail, !detail.isEmpty {
                    Text(detail).font(.caption).foregroundStyle(.secondary).textSelection(.enabled)
                }
            }
            Spacer(minLength: 8)
            trailing
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
        .background(RoundedRectangle(cornerRadius: 10, style: .continuous).fill(tint.opacity(0.09)))
        .overlay(RoundedRectangle(cornerRadius: 10, style: .continuous).strokeBorder(tint.opacity(0.24), lineWidth: 0.75))
    }
}

extension CalloutBanner where Trailing == EmptyView {
    init(symbol: String, title: String, detail: String? = nil, tint: Color = .accentColor) {
        self.init(symbol: symbol, title: title, detail: detail, tint: tint, trailing: { EmptyView() })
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

struct EmptyHint<Actions: View>: View {
    let symbol: String
    let title: String
    var detail: String? = nil
    @ViewBuilder var actions: Actions

    var body: some View {
        ContentUnavailableView {
            Label(title, systemImage: symbol)
        } description: {
            if let detail { Text(detail) }
        } actions: {
            actions
        }
        .frame(maxWidth: .infinity)
        .padding(.vertical, 24)
    }
}

extension EmptyHint where Actions == EmptyView {
    init(symbol: String, title: String, detail: String? = nil) {
        self.init(symbol: symbol, title: title, detail: detail, actions: { EmptyView() })
    }
}

/// Native macOS loading state with a spinner and clear hierarchy.
struct LoadingHint: View {
    let title: String
    var detail: String? = nil

    var body: some View {
        VStack(spacing: 10) {
            ProgressView().controlSize(.regular)
            Text(title).font(.headline).foregroundStyle(.primary)
            if let detail {
                Text(detail)
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .multilineTextAlignment(.center)
                    .frame(maxWidth: 420)
            }
        }
        .frame(maxWidth: .infinity)
        .padding(.vertical, 36)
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

/// A borderless pull-down menu matching ``RowAction`` sizing and hover feedback.
struct MenuButton<Label: View, Items: View>: View {
    var help: String = "More actions"
    @ViewBuilder var items: Items
    @ViewBuilder var label: Label
    @State private var hover = false

    var body: some View {
        Menu { items } label: {
            label
                .frame(width: 24, height: 24)
                .background(
                    RoundedRectangle(cornerRadius: 5, style: .continuous)
                        .fill(hover ? Color.primary.opacity(0.08) : .clear)
                )
                .contentShape(Rectangle())
        }
        .menuStyle(.borderlessButton)
        .menuIndicator(.hidden)
        .fixedSize()
        .onHover { hover = $0 }
        .help(help)
        .accessibilityLabel(help)
    }
}
