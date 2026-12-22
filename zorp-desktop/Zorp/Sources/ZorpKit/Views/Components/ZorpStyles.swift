import SwiftUI

/// The main action: a capsule filled with the theme's primary colour.
public struct ZorpPrimaryButtonStyle: ButtonStyle {
    @Environment(\.zorpTheme) private var theme
    @Environment(\.isEnabled) private var isEnabled

    public init() {}

    public func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.zorp(13, weight: .medium))
            .foregroundStyle(theme.onPrimary)
            .padding(.horizontal, 14)
            .padding(.vertical, 6)
            .background(Capsule().fill(theme.primary))
            .opacity(isEnabled ? (configuration.isPressed ? 0.8 : 1) : 0.45)
            .contentShape(Capsule())
    }
}

/// A secondary action or chip: a capsule on the surface colour with a hairline border.
public struct ZorpPillButtonStyle: ButtonStyle {
    @Environment(\.zorpTheme) private var theme
    @Environment(\.isEnabled) private var isEnabled

    public init() {}

    public func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.zorp(12, weight: .medium))
            .foregroundStyle(theme.text)
            .padding(.horizontal, 12)
            .padding(.vertical, 5)
            .background(Capsule().fill(configuration.isPressed ? theme.border : theme.surface))
            .overlay(Capsule().strokeBorder(theme.border, lineWidth: 1))
            .opacity(isEnabled ? 1 : 0.45)
            .contentShape(Capsule())
    }
}

struct ZorpCard: ViewModifier {
    @Environment(\.zorpTheme) private var theme

    func body(content: Content) -> some View {
        let shape = RoundedRectangle(cornerRadius: 14, style: .continuous)
        content
            .background(shape.fill(theme.surface))
            .overlay(shape.strokeBorder(theme.border, lineWidth: 1))
    }
}

public extension View {
    /// A rounded card: surface fill, radius 14, border stroke. Add padding before it.
    func zorpCard() -> some View {
        modifier(ZorpCard())
    }
}

/// A round-20 panel: surface fill and a border, as the design's cards.
struct ZorpPanel: ViewModifier {
    @Environment(\.zorpTheme) private var theme
    var padding: CGFloat = 18

    func body(content: Content) -> some View {
        let shape = RoundedRectangle(cornerRadius: 20, style: .continuous)
        content
            .padding(padding)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(shape.fill(theme.surface))
            .overlay(shape.strokeBorder(theme.border.opacity(0.85), lineWidth: 1))
    }
}

extension View {
    func zorpPanel(padding: CGFloat = 18) -> some View { modifier(ZorpPanel(padding: padding)) }

    /// A small tinted square holding an icon or a letter.
    func zorpTile(_ tint: Color, size: CGFloat, radius: CGFloat) -> some View {
        frame(width: size, height: size)
            .foregroundStyle(tint)
            .background(RoundedRectangle(cornerRadius: radius, style: .continuous).fill(tint.opacity(0.16)))
    }
}

/// The design's 36pt capsule buttons: secondary on the surface, or the red
/// Stop.
struct ZorpLargePillStyle: ButtonStyle {
    enum Kind { case secondary, stop }
    var kind: Kind = .secondary
    @Environment(\.zorpTheme) private var theme
    @Environment(\.isEnabled) private var isEnabled

    func makeBody(configuration: Configuration) -> some View {
        let fg = kind == .stop ? theme.danger : theme.text
        configuration.label
            .font(.zorp(13))
            .foregroundStyle(fg)
            .padding(.horizontal, 16)
            .frame(height: 36)
            .background(Capsule().fill(kind == .stop ? theme.danger.opacity(0.1) : theme.surface))
            .overlay(Capsule().strokeBorder(kind == .stop ? theme.danger.opacity(0.3) : theme.border, lineWidth: 1))
            .opacity(isEnabled ? (configuration.isPressed ? 0.75 : 1) : 0.45)
            .contentShape(Capsule())
    }
}

/// The design's 34×20 switch in the primary colour.
struct ZorpSwitchStyle: ToggleStyle {
    @Environment(\.zorpTheme) private var theme

    func makeBody(configuration: Configuration) -> some View {
        Button {
            configuration.isOn.toggle()
        } label: {
            Capsule()
                .fill(configuration.isOn ? theme.primary : theme.border)
                .frame(width: 34, height: 20)
                .overlay(alignment: configuration.isOn ? .trailing : .leading) {
                    Circle().fill(.white).frame(width: 16, height: 16).padding(2)
                }
        }
        .buttonStyle(.plain)
        .accessibilityRepresentation { Toggle(isOn: configuration.$isOn) { configuration.label } }
    }
}

/// A 16pt rounded checkbox, filled with `soft` when on.
struct ZorpCheckboxStyle: ToggleStyle {
    @Environment(\.zorpTheme) private var theme

    func makeBody(configuration: Configuration) -> some View {
        Button {
            configuration.isOn.toggle()
        } label: {
            RoundedRectangle(cornerRadius: 4, style: .continuous)
                .fill(configuration.isOn ? theme.soft : theme.surface)
                .overlay(RoundedRectangle(cornerRadius: 4, style: .continuous)
                    .strokeBorder(configuration.isOn ? .clear : theme.muted.opacity(0.6), lineWidth: 1.2))
                .overlay {
                    if configuration.isOn {
                        Image(systemName: "checkmark").font(.system(size: 10, weight: .bold)).foregroundStyle(.white)
                    }
                }
                .frame(width: 16, height: 16)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityRepresentation { Toggle(isOn: configuration.$isOn) { configuration.label } }
    }
}
