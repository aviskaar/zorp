import AppKit
import SwiftUI

/// "Test this model": can the connected model drive the agent on this Mac?
/// The same routes and the same layout as `web/src/tryout.ts` (ADR 0168).
/// Shown under the model form in Settings and on the guide's last step.
///
/// Every state is a word on screen. Colour only repeats it.
struct TryoutSection: View {
    @State private var model: TryoutModel
    @State private var full = false
    @State private var copied = false
    @Environment(\.zorpTheme) private var theme

    /// Draw nothing when the server has no `zorp-agent` to run. The guide
    /// sets it: its last step should not end on a sentence about a missing
    /// program. Settings leaves it off, so the reason can be read there.
    private let quietWhenUnavailable: Bool

    init(client: ZorpClient, quietWhenUnavailable: Bool = false) {
        _model = State(initialValue: TryoutModel(client: client))
        self.quietWhenUnavailable = quietWhenUnavailable
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            if let status = model.status, status.available || !quietWhenUnavailable {
                SettingsSectionLabel("Test this model")
                    .padding(.bottom, 10)
                Text(status.estimate(full: full))
                    .font(.zorp(12))
                    .foregroundStyle(theme.muted)
                    .fixedSize(horizontal: false, vertical: true)
                Toggle("Run every task (takes longer)", isOn: $full)
                    .toggleStyle(.checkbox)
                    .font(.zorp(12))
                    .disabled(status.running)
                HStack(spacing: 8) {
                    Text(model.error ?? status.statusLine)
                        .font(.zorp(12))
                        .foregroundStyle(model.error == nil ? theme.text : theme.danger)
                        .fixedSize(horizontal: false, vertical: true)
                        .accessibilityAddTraits(.updatesFrequently)
                    Spacer()
                    if status.running {
                        Button("Cancel test") { Task { await model.cancel() } }
                            .buttonStyle(.settingsSecondary)
                    } else {
                        Button(status.run == nil ? "Test this model" : "Test again") {
                            copied = false
                            Task { await model.start(full: full) }
                        }
                        .buttonStyle(.settingsSecondary)
                        .disabled(model.busy || !status.available || !status.configured)
                        .accessibilityHint(status.estimate(full: full))
                    }
                }
                if let run = status.run {
                    if !run.running, let report = run.report {
                        card(run, report, catalogue: status.catalogue.count)
                    }
                    VStack(alignment: .leading, spacing: 3) {
                        ForEach(run.rows) { row in
                            HStack(spacing: 8) {
                                Text(row.state.rawValue)
                                    .foregroundStyle(color(row.state))
                                    .frame(width: 64, alignment: .leading)
                                Text(row.task).foregroundStyle(row.state == .waiting ? theme.muted : theme.text)
                                Spacer()
                                Text(row.detail).foregroundStyle(theme.muted)
                            }
                            .font(.zorp(12).monospaced())
                            .accessibilityElement(children: .combine)
                        }
                    }
                }
            }
        }
        .task { await model.refresh() }
    }

    private func color(_ state: TryoutRow.State) -> Color {
        switch state {
        case .pass: theme.ok
        case .fail: theme.danger
        case .running: theme.text
        case .waiting, .notRun: theme.muted
        }
    }

    private func card(_ run: TryoutRun, _ report: TryoutReport, catalogue: Int) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            fact("Model", report.model)
            fact("Endpoint", report.endpoint)
            fact("Hardware", report.hardware.line)
            fact("Passed", run.passRate)
            fact("Speed", run.speed)
            fact("Tasks", run.scope(catalogue: catalogue))
            if let text = run.text {
                HStack(spacing: 8) {
                    Button("Copy result") {
                        // The block as the CLI prints it, untouched.
                        NSPasteboard.general.clearContents()
                        NSPasteboard.general.setString(text, forType: .string)
                        copied = true
                    }
                    .buttonStyle(.settingsSecondary)
                    if copied {
                        Text("Copied.").font(.zorp(12)).foregroundStyle(theme.muted)
                    }
                }
                .padding(.top, 4)
            }
        }
        .padding(14)
        .frame(maxWidth: .infinity, alignment: .leading)
        .modifier(SettingsCard())
    }

    private func fact(_ label: String, _ value: String) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 12) {
            Text(label).foregroundStyle(theme.muted).frame(width: 72, alignment: .leading)
            Text(value).foregroundStyle(theme.text).textSelection(.enabled)
        }
        .font(.zorp(12))
        .accessibilityElement(children: .combine)
    }
}
