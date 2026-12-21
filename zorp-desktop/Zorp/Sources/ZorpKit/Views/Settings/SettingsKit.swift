import SwiftUI

// The pieces every settings pane and the first-run guide are drawn from,
// sized as Settings.dc.html and System.dc.html draw them: capsule controls,
// cards with radius 18, rows with hairline dividers.

/// A pane: a 22pt title, a muted line under it, then its groups, scrolling.
struct SettingsPage<Content: View>: View {
    let title: String
    let subtitle: String
    @ViewBuilder let content: Content
    @Environment(\.zorpTheme) private var theme

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 20) {
                VStack(alignment: .leading, spacing: 6) {
                    Text(verbatim: title)
                        .font(.zorp(22, weight: .semibold, relativeTo: .title))
                        .kerning(-0.22)
                        .foregroundStyle(theme.text)
                    Text(verbatim: subtitle)
                        .font(.zorp(13))
                        .foregroundStyle(theme.muted)
                        .fixedSize(horizontal: false, vertical: true)
                }
                content
            }
            .padding(.horizontal, 32)
            .padding(.vertical, 26)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .scrollContentBackground(.hidden)
        .background(theme.bg)
        .clipped()
    }
}

/// A rounded card of rows. Each row draws a divider above itself and the
/// first one is clipped away, so callers just list rows.
struct SettingsGroup<Content: View>: View {
    @ViewBuilder let content: Content
    @Environment(\.zorpTheme) private var theme

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: 18, style: .continuous)
        VStack(alignment: .leading, spacing: 0) { content }
            .padding(.top, -1)
            .clipped()
            .padding(.vertical, 6)
            .padding(.horizontal, 18)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(shape.fill(theme.surface))
            .overlay(shape.strokeBorder(theme.border, lineWidth: 1))
    }
}

/// One row of a group: a label (and an optional muted line) on the left,
/// the control filling the rest. A fixed label width keeps the controls of
/// every row in a column, as the design's flex 1 : 2 split does.
struct SettingsRow<Control: View>: View {
    let label: String?
    var detail: String?
    var labelWidth: CGFloat? = 208
    @ViewBuilder let control: Control
    @Environment(\.zorpTheme) private var theme

    init(_ label: String?, detail: String? = nil, labelWidth: CGFloat? = 208, @ViewBuilder control: () -> Control) {
        self.label = label
        self.detail = detail
        self.labelWidth = labelWidth
        self.control = control()
    }

    var body: some View {
        HStack(spacing: 16) {
            if let label {
                VStack(alignment: .leading, spacing: 2) {
                    Text(verbatim: label).font(.zorp(13)).foregroundStyle(theme.text)
                    if let detail {
                        Text(verbatim: detail)
                            .font(.zorp(12))
                            .foregroundStyle(theme.muted)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }
                .frame(minWidth: labelWidth, maxWidth: labelWidth ?? .infinity, alignment: .leading)
            }
            control.frame(maxWidth: labelWidth == nil ? nil : .infinity, alignment: .leading)
        }
        .padding(.vertical, 14)
        .frame(maxWidth: .infinity, alignment: .leading)
        .overlay(alignment: .top) { SettingsDivider() }
    }
}

/// The row divider, a little softer than the card's own border.
struct SettingsDivider: View {
    @Environment(\.zorpTheme) private var theme
    var body: some View {
        Rectangle().fill(theme.border.opacity(0.75)).frame(height: 1)
    }
}

/// A row with a label and a muted value, for things that are read, not set.
struct SettingsValueRow: View {
    let label: String
    let value: String
    var mono = false
    @Environment(\.zorpTheme) private var theme

    var body: some View {
        SettingsRow(label) {
            Text(verbatim: value)
                .font(mono ? .system(size: 12, design: .monospaced) : .zorp(13))
                .foregroundStyle(theme.muted)
                .textSelection(.enabled)
                .lineLimit(3)
        }
    }
}

/// Small caps over a group, "Section label 11 / caps" in System.dc.html.
struct SettingsSectionLabel: View {
    let text: String
    @Environment(\.zorpTheme) private var theme

    init(_ text: String) { self.text = text }

    var body: some View {
        Text(verbatim: text.uppercased())
            .font(.zorp(11, weight: .semibold))
            .kerning(0.88)
            .foregroundStyle(theme.muted)
            .padding(.bottom, -10)
    }
}

/// A capsule text field 34pt high on the window background.
struct SettingsFieldStyle: ViewModifier {
    var mono = false
    var height: CGFloat = 34
    @Environment(\.zorpTheme) private var theme

    func body(content: Content) -> some View {
        content
            .textFieldStyle(.plain)
            .font(mono ? .system(size: 12, design: .monospaced) : .zorp(13))
            .foregroundStyle(theme.text)
            .padding(.horizontal, 14)
            .frame(height: height)
            .background(Capsule().fill(theme.bg))
            .overlay(Capsule().strokeBorder(theme.border, lineWidth: 1))
    }
}

extension View {
    func settingsField(mono: Bool = false, height: CGFloat = 34) -> some View {
        modifier(SettingsFieldStyle(mono: mono, height: height))
    }
}

/// A select drawn as a capsule field with a chevron, holding a menu.
struct SettingsMenuField<Items: View>: View {
    let title: String
    @ViewBuilder let items: Items
    @Environment(\.zorpTheme) private var theme

    var body: some View {
        Menu {
            items
        } label: {
            HStack {
                Text(verbatim: title).font(.zorp(13)).foregroundStyle(theme.text).lineLimit(1)
                Spacer(minLength: 8)
                Image(systemName: "chevron.down")
                    .font(.system(size: 10, weight: .semibold))
                    .foregroundStyle(theme.text)
            }
            .padding(.leading, 14)
            .padding(.trailing, 12)
            .frame(height: 34)
            .background(Capsule().fill(theme.bg))
            .overlay(Capsule().strokeBorder(theme.border, lineWidth: 1))
            .contentShape(Capsule())
        }
        .menuStyle(.button)
        .buttonStyle(.plain)
        .menuIndicator(.hidden)
        .accessibilityLabel(title)
    }
}

/// The 38 x 22 switch: primary when on, a border-coloured track when off.
struct SettingsSwitchStyle: ToggleStyle {
    @Environment(\.zorpTheme) private var theme

    func makeBody(configuration: Configuration) -> some View {
        HStack(spacing: 10) {
            configuration.label
            Capsule()
                .fill(configuration.isOn ? theme.primary : theme.border)
                .frame(width: 38, height: 22)
                .overlay(alignment: configuration.isOn ? .trailing : .leading) {
                    Circle()
                        .fill(configuration.isOn ? theme.onPrimary : theme.muted)
                        .frame(width: 18, height: 18)
                        .padding(2)
                }
                .animation(.easeOut(duration: 0.15), value: configuration.isOn)
                .onTapGesture { configuration.isOn.toggle() }
        }
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(.isButton)
        .accessibilityValue(configuration.isOn ? "on" : "off")
        .accessibilityAction { configuration.isOn.toggle() }
    }
}

/// Buttons as System.dc.html draws them: fully round, 36pt by default.
struct SettingsButtonStyle: ButtonStyle {
    enum Kind { case primary, secondary, danger }
    var kind: Kind = .secondary
    var height: CGFloat = 36
    var fullWidth = false
    @Environment(\.zorpTheme) private var theme
    @Environment(\.isEnabled) private var isEnabled

    func makeBody(configuration: Configuration) -> some View {
        let fill: Color = switch kind {
        case .primary: theme.primary
        case .secondary: .clear
        case .danger: theme.danger.opacity(theme.isDark ? 0.08 : 0.06)
        }
        let stroke: Color = switch kind {
        case .primary: .clear
        case .secondary: theme.border
        case .danger: theme.danger.opacity(0.3)
        }
        let ink: Color = switch kind {
        case .primary: theme.onPrimary
        case .secondary: theme.text
        case .danger: theme.danger
        }
        configuration.label
            .font(.zorp(height > 40 ? 14 : 13, weight: kind == .primary ? .semibold : .regular))
            .foregroundStyle(ink)
            .lineLimit(1)
            .padding(.horizontal, kind == .primary ? 18 : 16)
            .frame(maxWidth: fullWidth ? .infinity : nil)
            .frame(height: height)
            .background(Capsule().fill(fill))
            .overlay(Capsule().strokeBorder(stroke, lineWidth: 1))
            .overlay(Capsule().fill(theme.text.opacity(configuration.isPressed ? 0.08 : 0)))
            .opacity(isEnabled ? 1 : 0.45)
            .contentShape(Capsule())
    }
}

extension ButtonStyle where Self == SettingsButtonStyle {
    static var settingsPrimary: SettingsButtonStyle { SettingsButtonStyle(kind: .primary) }
    static var settingsSecondary: SettingsButtonStyle { SettingsButtonStyle(kind: .secondary) }
    static var settingsDanger: SettingsButtonStyle { SettingsButtonStyle(kind: .danger) }
}

/// A selectable card: the design's provider card, also used for onboarding
/// steps. Selected cards take a faint primary fill and a primary stroke.
struct SettingsCard: ViewModifier {
    var selected = false
    var radius: CGFloat = 16
    var dashed = false
    @Environment(\.zorpTheme) private var theme

    func body(content: Content) -> some View {
        let shape = RoundedRectangle(cornerRadius: radius, style: .continuous)
        content
            // Tints composite as the artboards mix them: over the ground in
            // a dark theme, over white surface in a light one.
            .background {
                if !dashed {
                    shape.fill(selected ? (theme.isDark ? theme.bg : theme.surface) : theme.surface)
                        .overlay(shape.fill(theme.primary.opacity(selected ? (theme.isDark ? 0.12 : 0.06) : 0)))
                }
            }
            .overlay {
                if dashed {
                    shape.strokeBorder(theme.border, style: StrokeStyle(lineWidth: 1, dash: [4, 3]))
                } else {
                    shape.strokeBorder(selected ? theme.primary.opacity(theme.isDark ? 0.4 : 0.35) : theme.border, lineWidth: 1)
                }
            }
            .contentShape(shape)
    }
}

extension View {
    func settingsCard(selected: Bool = false, radius: CGFloat = 16, dashed: Bool = false) -> some View {
        modifier(SettingsCard(selected: selected, radius: radius, dashed: dashed))
    }
}
