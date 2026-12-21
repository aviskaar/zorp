#if canImport(Testing)
import AppKit
import SwiftUI
import Testing
@testable import ZorpKit

/// WCAG 2 relative luminance of a colour, read back in sRGB.
private func luminance(_ color: Color) -> Double {
    let c = NSColor(color).usingColorSpace(.sRGB)!
    func channel(_ v: CGFloat) -> Double {
        let v = Double(v)
        return v <= 0.04045 ? v / 12.92 : pow((v + 0.055) / 1.055, 2.4)
    }
    return 0.2126 * channel(c.redComponent) + 0.7152 * channel(c.greenComponent) + 0.0722 * channel(c.blueComponent)
}

private func contrast(_ a: Color, _ b: Color) -> Double {
    let (x, y) = (luminance(a), luminance(b))
    return (max(x, y) + 0.05) / (min(x, y) + 0.05)
}

@Test func contrastMatchesTheWCAGFormula() {
    // Midnight's text on bg, worked by hand: 16.1:1.
    #expect(abs(contrast(ZorpTheme.default.text, ZorpTheme.default.bg) - 16.1) < 0.1)
    #expect(abs(contrast(.white, .black) - 21) < 0.01)
}

@Test(arguments: ZorpTheme.all)
func textIsReadableOnBackground(theme: ZorpTheme) {
    #expect(contrast(theme.text, theme.bg) >= 4.5, "\(theme.id)")
}

@Test(arguments: ZorpTheme.all)
func onPrimaryIsReadableOnPrimary(theme: ZorpTheme) {
    #expect(contrast(theme.onPrimary, theme.primary) >= 4.5, "\(theme.id)")
}

@Test func themesAreTheEightApprovedOnesWithUniqueIds() {
    let ids = ZorpTheme.all.map(\.id)
    #expect(ids.count == 8)
    #expect(Set(ids).count == ids.count)
}

@Test func anUnknownIdFallsBackToTheDefault() {
    #expect(ZorpTheme.named("bogus") == .default)
    #expect(ZorpTheme.default.id == "zorp-midnight")
    #expect(ZorpTheme.named("nord").name == "Nord")
}
#endif
