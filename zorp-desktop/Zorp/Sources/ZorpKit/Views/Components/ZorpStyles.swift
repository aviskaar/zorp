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
