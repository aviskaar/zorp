---
status: accepted
date: 2026-12-21
---

# The Mac app has named themes and Poppins

**Decision:** The Mac app draws from one of eight named colour themes and
sets its interface text in Poppins. This is the foundation of a four-part
redesign; the screens move onto it in the parts that follow.

**One struct, read from the environment.** `ZorpTheme`
(`ZorpKit/Support/Theme.swift`) has eleven colour roles: `bg`, `chrome`,
`surface`, `border`, `text`, `muted`, `primary`, `onPrimary`, `accent`, `ok`
and `danger`. The eight are Zorp Midnight (the default), Zorp Daylight, One
Dark, Dracula, Nord, Tokyo Night, Catppuccin Mocha and Solarized Light. The
person picks one under Settings, Appearance. It is saved as an id in
`UserDefaults` (`zorp.theme`), and an unknown id falls back to Midnight. The
app puts the theme in the environment as `\.zorpTheme`, tints controls with
`primary` and sets the light or dark appearance to match. Views read roles
from the environment and never write colour literals.

**Readable is tested, not eyeballed.** `ThemeTests` checks that `text` on
`bg` and `onPrimary` on `primary` reach a WCAG contrast of 4.5:1 in every
theme. Solarized's own base03 on its blue reaches only 4.08:1, so its
`onPrimary` is a darker `001A21`.

**Poppins ships in the bundle, not in the package.** The four weights and
the OFL licence are in `zorp-desktop/Zorp/Fonts`. `package-dmg.sh` copies
them to `Contents/Resources/Fonts`, and `ATSApplicationFontsPath` registers
them at launch. They are not a SwiftPM resource, because `Bundle.module` does
not resolve inside the hand-assembled `.app`. `Font.zorp(_:weight:relativeTo:)`
asks for Poppins and gets the system font where it is not installed, as under
`swift run`. Code stays in the system monospaced font.

**Shared shapes.** `ZorpPrimaryButtonStyle`, `ZorpPillButtonStyle` and
`.zorpCard()` (`ZorpKit/Views/Components/ZorpStyles.swift`) are the round
capsule and card the later parts build with. There are no new dependencies.
