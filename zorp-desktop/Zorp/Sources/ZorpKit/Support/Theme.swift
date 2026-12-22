import SwiftUI

/// A named colour theme for the Mac app. Views read the active one from
/// `@Environment(\.zorpTheme)`; the app picks it from `@AppStorage("zorp.theme")`.
/// See `docs/DECISIONS.md` (2026-12-21).
public struct ZorpTheme: Identifiable, Equatable, Sendable {
    public let id: String
    public let name: String
    public let isDark: Bool
    /// The window background.
    public let bg: Color
    /// Sidebars, toolbars and other frame around the content.
    public let chrome: Color
    /// Cards, inputs and pills that sit on `bg`.
    public let surface: Color
    public let border: Color
    public let text: Color
    public let muted: Color
    public let primary: Color
    /// Text and icons drawn on `primary`.
    public let onPrimary: Color
    public let accent: Color
    public let ok: Color
    public let danger: Color
    /// Caution states: needs attention, untrusted, waiting.
    public let warning: Color
    /// A second data colour beside `accent`, e.g. a held-out loss line.
    public let soft: Color

    init(
        _ id: String, _ name: String, isDark: Bool,
        bg: UInt32, chrome: UInt32, surface: UInt32, border: UInt32,
        text: UInt32, muted: UInt32, primary: UInt32, onPrimary: UInt32,
        accent: UInt32, ok: UInt32, danger: UInt32,
        warning: UInt32, soft: UInt32
    ) {
        self.id = id
        self.name = name
        self.isDark = isDark
        self.bg = Color(hex: bg)
        self.chrome = Color(hex: chrome)
        self.surface = Color(hex: surface)
        self.border = Color(hex: border)
        self.text = Color(hex: text)
        self.muted = Color(hex: muted)
        self.primary = Color(hex: primary)
        self.onPrimary = Color(hex: onPrimary)
        self.accent = Color(hex: accent)
        self.ok = Color(hex: ok)
        self.danger = Color(hex: danger)
        self.warning = Color(hex: warning)
        self.soft = Color(hex: soft)
    }

    public static let all: [ZorpTheme] = [
        ZorpTheme("zorp-midnight", "Zorp Midnight", isDark: true,
                  bg: 0x0B0C0F, chrome: 0x0E0F13, surface: 0x121418, border: 0x23262D,
                  text: 0xE7E9EE, muted: 0x99A1AF, primary: 0x7C3AED, onPrimary: 0xFFFFFF,
                  accent: 0x5EEAD4, ok: 0x4ADE80, danger: 0xF87171,
                  warning: 0xF5B544, soft: 0xA78BFA),
        ZorpTheme("zorp-daylight", "Zorp Daylight", isDark: false,
                  bg: 0xF7F7F9, chrome: 0xEFEFF3, surface: 0xFFFFFF, border: 0xE2E3E8,
                  text: 0x15161A, muted: 0x5B6170, primary: 0x6D28D9, onPrimary: 0xFFFFFF,
                  accent: 0x0F766E, ok: 0x15803D, danger: 0xB91C1C,
                  warning: 0xB45309, soft: 0x8B5CF6),
        ZorpTheme("one-dark", "One Dark", isDark: true,
                  bg: 0x282C34, chrome: 0x21252B, surface: 0x2C313A, border: 0x3E4451,
                  text: 0xABB2BF, muted: 0x9DA5B4, primary: 0x61AFEF, onPrimary: 0x282C34,
                  accent: 0x98C379, ok: 0x98C379, danger: 0xE06C75,
                  warning: 0xE5C07B, soft: 0xC678DD),
        ZorpTheme("dracula", "Dracula", isDark: true,
                  bg: 0x282A36, chrome: 0x21222C, surface: 0x343746, border: 0x44475A,
                  text: 0xF8F8F2, muted: 0xB4B9D6, primary: 0xBD93F9, onPrimary: 0x282A36,
                  accent: 0xFF79C6, ok: 0x50FA7B, danger: 0xFF5555,
                  warning: 0xF1FA8C, soft: 0x8BE9FD),
        ZorpTheme("nord", "Nord", isDark: true,
                  bg: 0x2E3440, chrome: 0x292E39, surface: 0x3B4252, border: 0x434C5E,
                  text: 0xECEFF4, muted: 0xD8DEE9, primary: 0x88C0D0, onPrimary: 0x2E3440,
                  accent: 0xA3BE8C, ok: 0xA3BE8C, danger: 0xBF616A,
                  warning: 0xEBCB8B, soft: 0xB48EAD),
        ZorpTheme("tokyo-night", "Tokyo Night", isDark: true,
                  bg: 0x1A1B26, chrome: 0x16161E, surface: 0x24283B, border: 0x292E42,
                  text: 0xC0CAF5, muted: 0xA9B1D6, primary: 0x7AA2F7, onPrimary: 0x1A1B26,
                  accent: 0x9ECE6A, ok: 0x9ECE6A, danger: 0xF7768E,
                  warning: 0xE0AF68, soft: 0xBB9AF7),
        ZorpTheme("catppuccin-mocha", "Catppuccin Mocha", isDark: true,
                  bg: 0x1E1E2E, chrome: 0x181825, surface: 0x313244, border: 0x45475A,
                  text: 0xCDD6F4, muted: 0xA6ADC8, primary: 0xCBA6F7, onPrimary: 0x1E1E2E,
                  accent: 0x94E2D5, ok: 0xA6E3A1, danger: 0xF38BA8,
                  warning: 0xF9E2AF, soft: 0xB4BEFE),
        // onPrimary is darker than Solarized's base03 (002B36), which reads at
        // only 4.08:1 on its blue; 001A21 clears 4.5:1.
        ZorpTheme("solarized-light", "Solarized Light", isDark: false,
                  bg: 0xFDF6E3, chrome: 0xEEE8D5, surface: 0xFFFBF0, border: 0xDDD6C1,
                  text: 0x073642, muted: 0x586E75, primary: 0x268BD2, onPrimary: 0x001A21,
                  accent: 0x2AA198, ok: 0x859900, danger: 0xDC322F,
                  warning: 0xB58900, soft: 0x6C71C4),
    ]

    public static let `default` = all[0]

    /// The theme with this id, or the default for an unknown or stale id.
    public static func named(_ id: String) -> ZorpTheme {
        all.first { $0.id == id } ?? .default
    }
}

public extension EnvironmentValues {
    @Entry var zorpTheme: ZorpTheme = .default
}

public extension Font {
    /// Poppins at `size`, scaling with `relativeTo`. The DMG ships Poppins in
    /// `Contents/Resources/Fonts`; where it isn't installed (`swift run`)
    /// SwiftUI falls back to the system font on its own.
    static func zorp(_ size: CGFloat, weight: Font.Weight = .regular, relativeTo: Font.TextStyle = .body) -> Font {
        .custom("Poppins", size: size, relativeTo: relativeTo).weight(weight)
    }
}

/// Roles derived from the palette, shared by every mode.
extension ZorpTheme {
    /// Lines between the frame and the content, and between rows in a
    /// panel: a step softer than `border`.
    var hairline: Color { border.opacity(0.75) }
    /// A selected row or tab raised off the chrome.
    var raised: Color { isDark ? text.opacity(0.06) : surface }
    /// The ring around `raised`.
    var raisedRing: Color { text.opacity(isDark ? 0.12 : 0.17) }
    /// Secondary labels: counts, paths, timings. Quieter than `muted`.
    var dim: Color { muted.opacity(0.8) }
    /// A row sunk into a panel: a few percent of the text colour over `surface`.
    var inset: Color { text.opacity(isDark ? 0.025 : 0.045) }
}

extension Font {
    /// Paths, times, models and steps. The design's JetBrains Mono isn't
    /// bundled, so this is the system monospace.
    static func zorpMono(_ size: CGFloat, weight: Font.Weight = .regular) -> Font {
        .system(size: size, weight: weight, design: .monospaced)
    }
}

private extension Color {
    init(hex: UInt32) {
        self.init(
            .sRGB,
            red: Double((hex >> 16) & 0xFF) / 255,
            green: Double((hex >> 8) & 0xFF) / 255,
            blue: Double(hex & 0xFF) / 255
        )
    }
}
