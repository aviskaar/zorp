import SwiftUI

// The frame the Assistant and RL Studio share with the design: a 264pt
// sidebar (New chat, projects, the mode's own sections, the workspace) and
// round-20 panels on the window background.

extension ZorpTheme {
    /// A row sunk into a panel: a few percent of the text colour over `surface`.
    var inset: Color { text.opacity(isDark ? 0.025 : 0.045) }
    /// The rule between rows inside a panel, lighter than a panel's border.
    var hairline: Color { border.opacity(isDark ? 0.75 : 0.8) }
    /// Counts, timestamps and section labels: one step quieter than `muted`.
    var dim: Color { muted.opacity(0.82) }
    /// Sidebar rows that are not selected.
    var navText: Color { text.opacity(0.78) }
}

extension Font {
    /// Paths, times, models and steps. The design's JetBrains Mono isn't
    /// bundled, so this is the system monospace.
    static func zorpMono(_ size: CGFloat, weight: Font.Weight = .regular) -> Font {
        .system(size: size, weight: weight, design: .monospaced)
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

/// A sidebar entry: radius 10, the primary colour at 18% when selected.
/// Plain buttons rather than a `List`, so the system highlight never shows.
struct SidebarRow<Trailing: View>: View {
    let title: String
    var leading: AnyView?
    let selected: Bool
    let action: () -> Void
    @ViewBuilder var trailing: () -> Trailing
    @Environment(\.zorpTheme) private var theme

    init(_ title: String, leading: AnyView? = nil, selected: Bool = false,
         action: @escaping () -> Void, @ViewBuilder trailing: @escaping () -> Trailing = { EmptyView() }) {
        self.title = title
        self.leading = leading
        self.selected = selected
        self.action = action
        self.trailing = trailing
    }

    var body: some View {
        Button(action: action) {
            HStack(spacing: 10) {
                if let leading { leading }
                Text(title)
                    .font(.zorp(13))
                    .foregroundStyle(selected ? theme.text : theme.navText)
                    .lineLimit(1)
                    .truncationMode(.tail)
                Spacer(minLength: 6)
                trailing()
            }
            .padding(.horizontal, 10)
            .frame(height: 36)
            .background(RoundedRectangle(cornerRadius: 10, style: .continuous)
                .fill(selected ? theme.primary.opacity(0.18) : .clear))
            .contentShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(selected ? .isSelected : [])
    }
}

struct SidebarHeader: View {
    let title: String
    @Environment(\.zorpTheme) private var theme

    init(_ title: String) { self.title = title }

    var body: some View {
        Text(title.uppercased())
            .font(.zorp(11, weight: .semibold))
            .tracking(0.9)
            .foregroundStyle(theme.dim)
            .padding(.horizontal, 10)
            .padding(.vertical, 6)
            .frame(maxWidth: .infinity, alignment: .leading)
            .accessibilityAddTraits(.isHeader)
    }
}

/// The Assistant's and RL Studio's sidebar: New chat, the projects, the
/// mode's own sections, and the workspace at the foot.
struct ModeSidebar<Sections: View>: View {
    @Bindable var app: AppState
    @ViewBuilder var sections: () -> Sections
    @Environment(\.zorpTheme) private var theme

    var body: some View {
        VStack(spacing: 14) {
            Button {
                app.mode = .chat
                app.newChat()
            } label: {
                HStack(spacing: 8) {
                    Image(systemName: "plus").font(.system(size: 13, weight: .semibold))
                    Text("New chat").font(.zorp(13, weight: .semibold))
                    Text("⌘N").font(.zorpMono(11)).opacity(0.7)
                }
                .foregroundStyle(theme.onPrimary)
                .frame(maxWidth: .infinity)
                .frame(height: 38)
                .background(RoundedRectangle(cornerRadius: 12, style: .continuous).fill(theme.primary))
                .contentShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
            }
            .buttonStyle(.plain)
            .help("New chat (⌘N)")

            ScrollView {
                VStack(spacing: 14) {
                    if !app.projects.isEmpty {
                        VStack(spacing: 2) {
                            SidebarHeader("Projects")
                            ForEach(app.projects) { project in
                                SidebarRow(project.name, leading: AnyView(letter(project.name)), action: {
                                    app.mode = .chat
                                }) {
                                    Text("\(app.sessions.filter { $0.projectId == project.id }.count)")
                                        .font(.zorp(11)).foregroundStyle(theme.dim)
                                }
                                .help("Open Chat")
                            }
                        }
                    }
                    sections()
                }
            }
            .scrollIndicators(.never)

            workspace
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 14)
        .frame(width: 264)
        .frame(maxHeight: .infinity)
        .background(theme.chrome)
        .overlay(alignment: .trailing) { Rectangle().fill(theme.hairline).frame(width: 1) }
    }

    private func letter(_ name: String) -> some View {
        let tints = [theme.accent, theme.soft, theme.warning, theme.ok]
        let tint = tints[name.unicodeScalars.reduce(0) { $0 + Int($1.value) } % tints.count]
        return Text(name.prefix(1).uppercased())
            .font(.zorp(11, weight: .semibold))
            .zorpTile(tint, size: 22, radius: 7)
    }

    private var workspace: some View {
        HStack(spacing: 10) {
            Image(systemName: "folder")
                .font(.system(size: 13))
                .zorpTile(theme.muted, size: 30, radius: 10)
            VStack(alignment: .leading, spacing: 1) {
                Text("Workspace").font(.zorp(12, weight: .medium)).foregroundStyle(theme.text)
                Text(app.workspace?.path.map { ($0 as NSString).abbreviatingWithTildeInPath } ?? "Choose a workspace…")
                    .font(.zorpMono(11)).foregroundStyle(theme.dim)
                    .lineLimit(1).truncationMode(.tail)
            }
            Spacer(minLength: 0)
            Button {
                app.wantsSettings = true
            } label: {
                Image(systemName: "gearshape").font(.system(size: 14)).foregroundStyle(theme.muted)
                    .frame(width: 28, height: 28)
            }
            .buttonStyle(.plain)
            .help("Settings")
            .accessibilityLabel("Settings")
        }
        .padding(10)
        .background(RoundedRectangle(cornerRadius: 14, style: .continuous).fill(theme.surface))
        .overlay(RoundedRectangle(cornerRadius: 14, style: .continuous).strokeBorder(theme.border.opacity(0.85)))
        .contentShape(Rectangle())
        .onTapGesture { app.wantsWorkspacePicker = true }
        .help("The folder Zorp works in. Click to change it.")
    }
}
