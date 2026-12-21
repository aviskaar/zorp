import AppKit
import Charts
import SwiftUI

/// The toolbar control that moves the window between Chat and RL Studio.
struct ModeSwitcher: View {
    @Bindable var app: AppState
    @Environment(\.zorpTheme) private var theme

    var body: some View {
        HStack(spacing: 2) {
            segment("Chat", mode: .chat)
            segment(assistantTitle, mode: .assistant)
            segment("RL Studio", mode: .studio)
        }
        .padding(3)
        .background(Capsule().fill(theme.surface))
        .overlay(Capsule().strokeBorder(theme.border, lineWidth: 1))
        .fixedSize()
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Mode")
        .help("Chat (⌘1), the Assistant (⌘2), or train your own model in RL Studio (⌘3)")
    }

    private func segment(_ title: String, mode: AppState.Mode) -> some View {
        let selected = app.mode == mode
        return Button {
            app.mode = mode
        } label: {
            Text(title)
                .font(.zorp(13, weight: .medium))
                .foregroundStyle(selected ? theme.text : theme.muted)
                .padding(.horizontal, 16)
                .padding(.vertical, 6)
                .background(Capsule().fill(selected ? theme.raised : Color.clear))
                .overlay(Capsule().strokeBorder(selected ? theme.raisedRing : Color.clear, lineWidth: 1))
                .contentShape(Capsule())
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(selected ? .isSelected : [])
    }

    /// The segment carries the count of pings not yet seen.
    private var assistantTitle: String {
        app.assistant.unseen > 0 ? "Assistant (\(app.assistant.unseen))" : "Assistant"
    }
}

/// RL Studio: rate answers in chat, fine-tune on them or on a dataset,
/// pretrain from scratch, and send chat to what you trained (ADR 0157).
public struct RLStudioView: View {
    @Bindable var app: AppState
    @Environment(\.zorpTheme) private var theme
    @AppStorage("rlstudio.specialize.session") private var sessionId = ""
    @State private var runs: [SpecSummary] = []
    private var model: DevModeModel { app.studio }

    public init(app: AppState) {
        self.app = app
    }

    public var body: some View {
        HStack(spacing: 0) {
            ModeSidebar(app: app) { sections }
            Group {
                if let unavailable = model.unavailable {
                    ContentUnavailableView("RL Studio is unavailable", systemImage: "brain",
                                           description: Text(unavailable))
                } else {
                    pane
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .background(theme.bg)
            .safeAreaInset(edge: .bottom) {
                if let message = model.message {
                    HStack {
                        if model.training { ProgressView().controlSize(.small) }
                        Text(message).font(.zorp(13)).foregroundStyle(theme.text).textSelection(.enabled)
                        Spacer()
                        Button { model.message = nil } label: { Image(systemName: "xmark") }
                            .buttonStyle(.borderless)
                            .accessibilityLabel("Dismiss")
                    }
                    .padding(10)
                    .background(theme.chrome)
                }
            }
        }
        .background(theme.bg)
        .navigationTitle("RL Studio")
        .navigationSubtitle(app.studioSection.title)
        .toolbar {
            ToolbarItem(placement: .principal) { ModeSwitcher(app: app) }
        }
        .task { await model.load() }
        .task(id: sessionId) { runs = (try? await model.client.specList()) ?? runs }
    }

    /// Runs are Specialize sessions, models are checkpoints, and the rest
    /// of the studio sits under them.
    @ViewBuilder private var sections: some View {
        VStack(spacing: 2) {
            SidebarHeader("Runs")
            ForEach(runs) { run in
                let selected = app.studioSection == .specialize && sessionId == run.id
                SidebarRow(run.goal, selected: selected, action: {
                    sessionId = run.id
                    app.studioSection = .specialize
                }) {
                    if selected, model.training {
                        Circle().fill(theme.accent).frame(width: 7, height: 7)
                    } else {
                        Text(run.stage).font(.zorp(11)).foregroundStyle(run.stage == "evaluated" ? theme.ok : theme.faint)
                    }
                }
            }
            SidebarRow("New run", selected: app.studioSection == .specialize && sessionId.isEmpty, action: {
                sessionId = ""
                app.studioSection = .specialize
            }) {
                Image(systemName: "plus").font(.system(size: 11, weight: .semibold)).foregroundStyle(theme.faint)
            }

            SidebarHeader("Models").padding(.top, 6)
            ForEach(model.checkpoints.reversed().prefix(3)) { c in
                SidebarRow("\(c.runId) · \(c.isFineTune ? "tuned" : "pretrained")", action: {
                    app.studioSection = .models
                })
            }
            SidebarRow(model.checkpoints.isEmpty ? "No models yet" : "All models",
                       selected: app.studioSection == .models, action: { app.studioSection = .models }) {
                if !model.checkpoints.isEmpty {
                    Text("\(model.checkpoints.count)").font(.zorp(11)).foregroundStyle(theme.faint)
                }
            }

            SidebarHeader("Studio").padding(.top, 6)
            ForEach([StudioSection.start, .feedback, .finetune, .pretrain, .tokenizer, .architecture], id: \.self) { s in
                SidebarRow(s.title, selected: app.studioSection == s, action: { app.studioSection = s }) {
                    if s == .feedback, model.newExamples > 0 {
                        Text("\(model.newExamples)").font(.zorp(11)).foregroundStyle(theme.accent)
                    }
                }
            }
        }
    }

    @ViewBuilder private var pane: some View {
        switch app.studioSection {
        case .start: StartPane(app: app)
        case .specialize: SpecializePane(app: app)
        case .feedback: FeedbackPane(app: app)
        case .finetune: FineTunePane(app: app)
        case .models: ModelsPane(app: app)
        case .pretrain: PretrainTab(model: model).padding()
        case .tokenizer: TokenizerTab(model: model)
        case .architecture: ArchitectureTab(model: model)
        }
    }
}

/// The top of a studio page: a mono eyebrow, the title, and its actions.
struct StudioHeader<Actions: View>: View {
    let eyebrow: String
    let title: String
    @ViewBuilder var actions: () -> Actions
    @Environment(\.zorpTheme) private var theme

    var body: some View {
        HStack(alignment: .center, spacing: 12) {
            VStack(alignment: .leading, spacing: 4) {
                Text(eyebrow.uppercased()).font(.zorpMono(12)).foregroundStyle(theme.soft)
                Text(title)
                    .font(.zorp(26, weight: .semibold, relativeTo: .title))
                    .tracking(-0.52)
                    .foregroundStyle(theme.text)
                    .lineLimit(1)
                    .truncationMode(.tail)
            }
            Spacer(minLength: 12)
            actions()
        }
    }
}


/// The loop on one page, each step saying where it stands.
struct StartPane: View {
    @Bindable var app: AppState
    @Environment(\.zorpTheme) private var theme
    private var model: DevModeModel { app.studio }
    private var ready: Bool { model.status?.environmentStatus == "ready" }

    var body: some View {
        Form {
            Section {
                Text("Make a model of your own from the way you work. Rate answers in chat, fine-tune a model on the ones you liked or rewrote, then chat with it. Each round you rate, it learns again.")
                    .foregroundStyle(.secondary)
            }
            Section("1. Training environment") {
                LabeledContent("Status") {
                    Label(model.status?.environmentStatus ?? "checking…",
                          systemImage: ready ? "checkmark.circle.fill" : "exclamationmark.circle")
                        .foregroundStyle(ready ? theme.ok : theme.warning)
                }
                if !ready {
                    Text("Training runs on this Mac's GPU through MLX, in its own Python environment at ~/.zorp/training-env. Setting it up downloads a few hundred megabytes once.")
                        .font(.caption).foregroundStyle(.secondary)
                    HStack {
                        Spacer()
                        Button(model.settingUp ? "Setting up…" : "Set Up Environment") {
                            Task { await model.setUpEnvironment() }
                        }
                        .buttonStyle(ZorpPrimaryButtonStyle())
                        .disabled(model.settingUp)
                    }
                }
            }
            Section("2. Rate answers in chat") {
                LabeledContent("Answers rated", value: "\(model.workLogCounts?.total ?? 0)")
                LabeledContent("Ready to train on", value: "\(model.trainable)")
                Text("Under each answer in chat: a thumbs-up, or Better answer… to write the one you wanted. A thumbs-down alone is not trained on.")
                    .font(.caption).foregroundStyle(.secondary)
                HStack {
                    Spacer()
                    Button("Go to Chat") { app.mode = .chat }
                }
            }
            Section("3. Fine-tune") {
                Text(model.newExamples > 0
                     ? "\(model.newExamples) new \(model.newExamples == 1 ? "example" : "examples") since your last round."
                     : "No new examples since your last round. You can also fine-tune on a JSONL file.")
                HStack {
                    Spacer()
                    Button("Fine-tune…") { app.studioSection = .finetune }
                        .buttonStyle(ZorpPrimaryButtonStyle())
                        .disabled(!ready)
                }
            }
            Section("4. Chat with it") {
                LabeledContent("Models", value: model.modelsLoaded ? "\(model.checkpoints.count)" : "…")
                HStack {
                    Spacer()
                    Button("Models…") { app.studioSection = .models }
                }
            }
        }
        .formStyle(.grouped)
        .scrollContentBackground(.hidden)
    }
}

/// Every answer rated in chat, and whether the next round trains on it.
struct FeedbackPane: View {
    @Bindable var app: AppState
    @Environment(\.zorpTheme) private var theme
    private var model: DevModeModel { app.studio }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 18) {
                Metric(label: "Rated", value: "\(model.workLogCounts?.total ?? 0)")
                Metric(label: "Thumbs up", value: "\(model.workLogCounts?.thumbsUp ?? 0)")
                Metric(label: "Thumbs down", value: "\(model.workLogCounts?.thumbsDown ?? 0)")
                Metric(label: "Rewritten", value: "\(model.workLogCounts?.edited ?? 0)")
                Metric(label: "Trains on", value: "\(model.trainable)")
                Spacer()
                Button("Refresh") { Task { await model.loadWorkLog() } }
                    .buttonStyle(ZorpPillButtonStyle())
                Button("Fine-tune on These…") { app.studioSection = .finetune }
                    .buttonStyle(ZorpPrimaryButtonStyle())
                    .disabled(model.trainable == 0)
            }
            .padding([.horizontal, .top])
            List(model.workLog) { row in
                VStack(alignment: .leading, spacing: 4) {
                    HStack {
                        Text(row.prompt).font(.zorp(13, weight: .semibold, relativeTo: .headline)).lineLimit(2)
                        Spacer()
                        Text(tag(row)).font(.caption)
                            .padding(.horizontal, 6).padding(.vertical, 2)
                            .background((row.trainsOn ? theme.ok : theme.muted).opacity(0.15))
                            .clipShape(Capsule())
                    }
                    Text(row.editedAnswer ?? row.answer).font(.callout).foregroundStyle(theme.muted).lineLimit(3)
                    if !row.model.isEmpty {
                        Text(row.model).font(.caption2).foregroundStyle(.tertiary)
                    }
                }
                .padding(.vertical, 4)
                .listRowBackground(Color.clear)
            }
            .scrollContentBackground(.hidden)
            .overlay {
                if model.workLog.isEmpty {
                    ContentUnavailableView("No feedback yet", systemImage: "hand.thumbsup",
                                           description: Text("Rate answers in chat with a thumbs-up or Better answer…, and they show up here."))
                }
            }
        }
    }

    private func tag(_ row: WorkLogRow) -> String {
        if row.editedAnswer?.isEmpty == false { return "Rewritten · trains" }
        switch row.feedback {
        case "up": return "👍 · trains"
        case "down": return "👎 · not trained on"
        default: return "Unrated"
        }
    }
}

/// A fine-tune round: a base model, the data, a few settings, and the run.
struct FineTunePane: View {
    @Bindable var app: AppState
    @Environment(\.zorpTheme) private var theme
    private var model: DevModeModel { app.studio }
    @AppStorage("rlstudio.baseModel") private var baseModel = "mlx-community/Qwen3-0.6B-4bit"
    @State private var source = "feedback"
    @State private var datasetPath = ""
    @State private var validationPath = ""
    @State private var method = "lora"
    @State private var steps = 100
    @State private var learningRate = "1e-5"
    @State private var runName = ""
    /// The step count the run on screen started with, for its axis and bar.
    @State private var runSteps: Int?

    private var ready: Bool { model.status?.environmentStatus == "ready" }
    private var canStart: Bool {
        ready && !model.training && !baseModel.isEmpty
            && (source == "feedback" ? model.trainable > 0 : !datasetPath.isEmpty)
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 22) {
                StudioHeader(eyebrow: "RL Studio · Fine-tune", title: model.runId ?? "New fine-tune") {
                    RunActions(app: app)
                }
                HStack(alignment: .top, spacing: 16) {
                    form.frame(width: 360)
                    RunView(app: app, details: details, total: model.training || model.finished ? runSteps : nil)
                }
            }
            .padding(.top, 28)
            .padding(.horizontal, 32)
            .padding(.bottom, 32)
        }
    }

    private var details: [(String, String)] {
        [("Base model", baseModel),
         ("Train on", source == "feedback" ? "\(model.trainable) rated answers" : (datasetPath as NSString).lastPathComponent),
         ("Method", method == "lora" ? "LoRA" : "Full fine-tune"),
         ("Steps", "\(steps)"),
         ("Learning rate", learningRate)]
    }

    private var form: some View {
        VStack(alignment: .leading, spacing: 14) {
            if !ready {
                VStack(alignment: .leading, spacing: 8) {
                    Label("Set up the training environment first.", systemImage: "exclamationmark.triangle")
                        .foregroundStyle(theme.warning)
                    Button("Go to Start Here") { app.studioSection = .start }
                        .buttonStyle(ZorpPillButtonStyle())
                }
                .font(.zorp(13))
                .zorpPanel()
            }
            VStack(alignment: .leading, spacing: 10) {
                Text("Base model").font(.zorp(14, weight: .semibold)).foregroundStyle(theme.text)
                TextField("Model", text: $baseModel, prompt: Text("Hugging Face id or folder"))
                    .textFieldStyle(.roundedBorder)
                Text("A Hugging Face id such as mlx-community/Qwen3-0.6B-4bit, downloaded once, or a model folder on this Mac.")
                    .font(.zorp(12)).foregroundStyle(theme.muted)
                    .fixedSize(horizontal: false, vertical: true)
            }
            .zorpPanel()
            VStack(alignment: .leading, spacing: 10) {
                Text("Train on").font(.zorp(14, weight: .semibold)).foregroundStyle(theme.text)
                Picker("Data", selection: $source) {
                    Text("My feedback (\(model.trainable))").tag("feedback")
                    Text("A JSONL file").tag("file")
                }
                .pickerStyle(.radioGroup)
                .labelsHidden()
                if source == "file" {
                    HStack {
                        TextField("Training file", text: $datasetPath).textFieldStyle(.roundedBorder)
                        Button("Choose…") { if let p = FilePicker.file(types: ["jsonl"]) { datasetPath = p } }
                    }
                    HStack {
                        TextField("Validation file (optional)", text: $validationPath).textFieldStyle(.roundedBorder)
                        Button("Choose…") { if let p = FilePicker.file(types: ["jsonl"]) { validationPath = p } }
                    }
                    Text("One JSON object per line: {\"messages\": [...]} ending in the assistant's answer, or {\"prompt\": ..., \"completion\": ...}.")
                        .font(.zorp(12)).foregroundStyle(theme.muted)
                        .fixedSize(horizontal: false, vertical: true)
                } else if model.trainable == 0 {
                    Text("Nothing to train on yet. Rate some answers in chat first.")
                        .font(.zorp(12)).foregroundStyle(theme.warning)
                }
            }
            .zorpPanel()
            VStack(alignment: .leading, spacing: 10) {
                Text("Settings").font(.zorp(14, weight: .semibold)).foregroundStyle(theme.text)
                Picker("Method", selection: $method) {
                    Text("LoRA adapters (fast, small)").tag("lora")
                    Text("Full fine-tune").tag("sft")
                }
                Stepper("Steps: \(steps)", value: $steps, in: 10...5000, step: 10)
                LabeledContent("Learning rate") {
                    TextField("Learning rate", text: $learningRate).textFieldStyle(.roundedBorder).labelsHidden()
                }
                LabeledContent("Name") {
                    TextField("Name", text: $runName, prompt: Text(defaultName)).textFieldStyle(.roundedBorder).labelsHidden()
                }
                Button("Start Fine-tune") { Task { await start() } }
                    .buttonStyle(ZorpPrimaryButtonStyle())
                    .disabled(!canStart)
                    .padding(.top, 4)
            }
            .font(.zorp(13))
            .zorpPanel()
        }
    }

    private var defaultName: String {
        let f = DateFormatter()
        f.dateFormat = "yyyyMMdd-HHmm"
        return "ft-\(f.string(from: Date()))"
    }

    private func start() async {
        let name = runName.trimmingCharacters(in: .whitespaces)
        var config = FineTuneJobConfig(runId: name.isEmpty ? defaultName : name, baseModel: baseModel)
        config.method = method
        config.iters = steps
        config.checkpointEverySteps = max(10, steps / 4)
        config.learningRate = Double(learningRate) ?? 1e-5
        let fromFile = source == "file"
        runSteps = steps
        await model.startFineTune(config,
                                  dataset: fromFile ? datasetPath : nil,
                                  validation: fromFile && !validationPath.isEmpty ? validationPath : nil)
    }
}

/// Stop while a run trains, and Show in Finder once it has a checkpoint.
struct RunActions: View {
    @Bindable var app: AppState
    var runId: String?
    /// Whether the run training now is the one on this page.
    var isLive = true
    private var model: DevModeModel { app.studio }

    var body: some View {
        HStack(spacing: 10) {
            if model.training, isLive {
                Button("Stop") { Task { await model.stop() } }
                    .buttonStyle(ZorpLargePillStyle(kind: .stop))
            }
            if let dir = model.checkpoints.first(where: { $0.runId == (runId ?? model.runId) })?.checkpointDir {
                Button("Show in Finder") {
                    NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: dir)])
                }
                .buttonStyle(ZorpLargePillStyle())
            }
        }
    }
}

/// The run on screen: the loss card beside the run's details, the samples
/// under them, and once a fine-tune finishes, the way to chat with it.
struct RunView: View {
    @Bindable var app: AppState
    /// The settings the run card lists, label then value.
    var details: [(String, String)]
    /// The run's step count, when known, for the x axis and the progress bar.
    var total: Int?
    /// Whether the run card adds what the stream reports (tokens/s, memory).
    var showLive = true
    @Environment(\.zorpTheme) private var theme
    private var model: DevModeModel { app.studio }

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            ViewThatFits(in: .horizontal) {
                HStack(alignment: .top, spacing: 16) {
                    LossCard(model: model, total: total).frame(minWidth: 480).layoutPriority(2)
                    RunDetailsCard(rows: details + live, progress: progress).frame(minWidth: 260, maxWidth: 380)
                }
                .fixedSize(horizontal: false, vertical: true)
                VStack(spacing: 16) {
                    LossCard(model: model, total: total)
                    RunDetailsCard(rows: details + live, progress: progress)
                }
            }
            if !model.samples.isEmpty { SamplesCard(model: model) }
            if model.finished, model.runKind == "finetune" {
                HStack {
                    Label("Finished", systemImage: "checkmark.circle.fill").foregroundStyle(theme.ok)
                    Spacer()
                    Button("Use in Chat") { Task { await useLatest() } }
                        .buttonStyle(ZorpPrimaryButtonStyle())
                }
                .font(.zorp(13))
            }
        }
    }

    /// What the stream reports as it goes.
    private var live: [(String, String)] {
        guard showLive, case .step(_, _, _, _, let tps, let mem, _, _, let peak)? = model.lastStep else { return [] }
        var rows = [("Tokens/s", String(format: "%.0f", tps)), ("Memory", String(format: "%.1f GB", peak ?? mem))]
        if let held = model.valLosses.last { rows.append(("Held-out loss", String(format: "%.3f", held.loss))) }
        return rows
    }

    private var progress: Double? {
        guard let total, total > 0, case .step(let step, _, _, _, _, _, _, _, _)? = model.lastStep else { return nil }
        return min(1, Double(step) / Double(total))
    }

    private func useLatest() async {
        if model.checkpoints.first(where: { $0.isFineTune && $0.runId == model.runId }) == nil {
            await model.load()
        }
        guard let checkpoint = model.checkpoints.first(where: { $0.isFineTune && $0.runId == model.runId }) else {
            model.message = "The finished model is not in Models yet. Open Models and refresh."
            return
        }
        if await model.useInChat(checkpoint, in: app) { app.mode = .chat }
    }
}

/// Training loss in the accent, held-out loss dashed in `soft`, the current
/// step marked, as the design draws it.
struct LossCard: View {
    var model: DevModeModel
    var total: Int?
    @Environment(\.zorpTheme) private var theme

    private struct Point: Identifiable {
        let series: String
        let step: Int
        let loss: Double
        var id: String { "\(series)-\(step)" }
    }

    private var points: [Point] {
        model.losses.map { Point(series: "Training", step: $0.step, loss: $0.loss) }
            + model.valLosses.map { Point(series: "Held out", step: $0.step, loss: $0.loss) }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack(spacing: 12) {
                Text("Loss").font(.zorp(14, weight: .semibold)).foregroundStyle(theme.text)
                if model.training {
                    chip("Training", theme.accent)
                } else if model.finished {
                    chip("Finished", theme.ok)
                }
                Spacer()
                Text(stepLine).font(.zorpMono(12)).foregroundStyle(theme.muted)
            }
            chart
                .frame(height: 240)
                .overlay {
                    if points.isEmpty {
                        Text(model.training ? "Loading the model…" : "No run yet.")
                            .font(.zorp(13)).foregroundStyle(theme.muted)
                    }
                }
            HStack(spacing: 18) {
                legend("Training loss") { Capsule().fill(theme.accent).frame(width: 14, height: 3) }
                legend("Held-out loss") {
                    Path { p in p.move(to: .init(x: 0, y: 1)); p.addLine(to: .init(x: 14, y: 1)) }
                        .stroke(theme.soft, style: StrokeStyle(lineWidth: 2, dash: [3, 2]))
                        .frame(width: 14, height: 2)
                }
            }
        }
        .frame(maxHeight: .infinity, alignment: .top)
        .zorpPanel(padding: 20)
    }

    private var stepLine: String {
        guard case .step(let step, _, _, _, _, _, let eta, _, _)? = model.lastStep else { return "" }
        let of = total.map { " / \($0.formatted())" } ?? ""
        let left = model.training && eta > 0 ? " · ~\(max(1, eta / 60)) min left" : ""
        return "step \(step.formatted())\(of)\(left)"
    }

    private var chart: some View {
        let last = model.losses.last
        return Chart {
            ForEach(points) { p in
                LineMark(x: .value("Step", p.step), y: .value("Loss", p.loss), series: .value("Series", p.series))
                    .foregroundStyle(LossChart.color(p.series, theme))
                    .lineStyle(LossChart.stroke(p.series))
                    .interpolationMethod(.monotone)
            }
            if let last {
                RuleMark(x: .value("Step", last.step))
                    .foregroundStyle(theme.border)
                    .lineStyle(StrokeStyle(lineWidth: 1, dash: [3, 3]))
                PointMark(x: .value("Step", last.step), y: .value("Loss", last.loss))
                    .symbol {
                        Circle().fill(theme.accent).frame(width: 10, height: 10)
                            .overlay(Circle().strokeBorder(theme.surface, lineWidth: 2))
                    }
            }
        }
        .chartXScale(domain: 0...max(total ?? 0, last?.step ?? 0, 1))
        .chartYScale(domain: yDomain)
        .chartXAxis {
            AxisMarks(values: xMarks) { value in
                // The last label hangs left of the end so the plot keeps it.
                AxisValueLabel(anchor: value.as(Int.self) == xMarks.last && xMarks.count > 2 ? .topTrailing : .top,
                               collisionResolution: .disabled).font(.zorpMono(10)).foregroundStyle(theme.faint)
            }
        }
        .chartYAxis {
            AxisMarks(position: .leading, values: .automatic(desiredCount: 4)) { _ in
                AxisGridLine(stroke: StrokeStyle(lineWidth: 1)).foregroundStyle(theme.rule)
                AxisValueLabel().font(.zorpMono(10)).foregroundStyle(theme.faint)
            }
        }
        .accessibilityLabel("Loss by step")
    }

    /// The losses with a little room around them, not down to zero.
    private var yDomain: ClosedRange<Double> {
        let all = points.map(\.loss)
        guard let lo = all.min(), let hi = all.max(), hi > lo else { return 0...1 }
        let pad = (hi - lo) * 0.08
        return (lo - pad)...(hi + pad)
    }

    /// The start, the step the run is at, and the end, as the design labels it.
    private var xMarks: [Int] {
        Array(Set([0, model.losses.last?.step, total].compactMap { $0 })).sorted()
    }

    private func chip(_ text: String, _ tint: Color) -> some View {
        HStack(spacing: 6) {
            Circle().fill(tint).frame(width: 6, height: 6)
            Text(text).font(.zorp(12))
        }
        .foregroundStyle(tint)
        .padding(.horizontal, 10)
        .frame(height: 24)
        .background(Capsule().fill(tint.opacity(0.14)))
    }

    private func legend(_ text: String, @ViewBuilder mark: () -> some View) -> some View {
        HStack(spacing: 6) {
            mark()
            Text(text).font(.zorp(12)).foregroundStyle(theme.muted)
        }
    }
}

/// The run's settings, one hairline-ruled row each, and a progress bar.
struct RunDetailsCard: View {
    var title = "Run"
    var rows: [(String, String)]
    var progress: Double?
    @Environment(\.zorpTheme) private var theme

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(title).font(.zorp(14, weight: .semibold)).foregroundStyle(theme.text).padding(.bottom, 8)
            ForEach(Array(rows.enumerated()), id: \.offset) { index, row in
                HStack(alignment: .firstTextBaseline, spacing: 12) {
                    Text(row.0).font(.zorp(13)).foregroundStyle(theme.muted)
                    Spacer(minLength: 8)
                    Text(row.1).font(.zorpMono(12)).foregroundStyle(theme.text)
                        .lineLimit(1).truncationMode(.middle)
                        .textSelection(.enabled)
                }
                .padding(.vertical, 9)
                .overlay(alignment: .bottom) {
                    if index < rows.count - 1 { Rectangle().fill(theme.rule).frame(height: 1) }
                }
            }
            if let progress {
                GeometryReader { g in
                    ZStack(alignment: .leading) {
                        Capsule().fill(theme.rule)
                        Capsule().fill(theme.soft).frame(width: g.size.width * progress)
                    }
                }
                .frame(height: 8)
                .padding(.top, 10)
                .accessibilityElement()
                .accessibilityLabel("Progress")
                .accessibilityValue("\(Int(progress * 100)) percent")
            }
        }
        .frame(maxHeight: .infinity, alignment: .top)
        .zorpPanel(padding: 20)
    }
}

/// What the model wrote at the last sample step.
struct SamplesCard: View {
    var model: DevModeModel
    @Environment(\.zorpTheme) private var theme

    var body: some View {
        let latest = model.samples.first?.step
        let shown = model.samples.filter { $0.step == latest }.prefix(4).reversed()
        VStack(alignment: .leading, spacing: 10) {
            HStack {
                Text("Samples (model output)").font(.zorp(14, weight: .semibold)).foregroundStyle(theme.text)
                Spacer()
                if let latest { Text("step \(latest.formatted())").font(.zorpMono(11)).foregroundStyle(theme.faint) }
            }
            LazyVGrid(columns: Array(repeating: GridItem(.flexible(), spacing: 10, alignment: .top), count: max(1, min(shown.count, 3))),
                      alignment: .leading, spacing: 10) {
                ForEach(Array(shown.enumerated()), id: \.offset) { _, sample in
                    VStack(alignment: .leading, spacing: 4) {
                        Text("“\(sample.prompt)”").font(.zorp(12)).foregroundStyle(theme.muted).lineLimit(2)
                        HStack(alignment: .firstTextBaseline, spacing: 4) {
                            Text("→").font(.zorp(13)).foregroundStyle(theme.text)
                            Text(sample.output).font(.zorpMono(13)).foregroundStyle(theme.accent).lineLimit(3)
                        }
                    }
                    .padding(.horizontal, 14)
                    .padding(.vertical, 12)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(RoundedRectangle(cornerRadius: 14, style: .continuous).fill(theme.inset))
                    .textSelection(.enabled)
                }
            }
        }
        .padding(.horizontal, 20)
        .padding(.vertical, 18)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: 20, style: .continuous).fill(theme.surface))
        .overlay(RoundedRectangle(cornerRadius: 20, style: .continuous).strokeBorder(theme.border.opacity(0.85)))
    }
}


/// Everything trained on this Mac, and the button that sends chat to one.
struct ModelsPane: View {
    @Bindable var app: AppState
    @Environment(\.zorpTheme) private var theme
    private var model: DevModeModel { app.studio }

    var body: some View {
        VStack(alignment: .leading) {
            HStack {
                Text("Models trained on this Mac. Use in Chat starts one here and sends your next message to it. Your previous model comes back with the button here, or when Zorp relaunches.")
                    .font(.callout).foregroundStyle(theme.muted)
                Spacer()
                if let previous = model.previousModel(in: app) {
                    Button("Back to \(previous)") { Task { await model.backToPreviousModel(in: app) } }
                        .buttonStyle(ZorpPillButtonStyle())
                }
                Button("Refresh") { Task { await model.load() } }
                    .buttonStyle(ZorpPillButtonStyle())
            }
            List(model.checkpoints.reversed()) { checkpoint in
                HStack {
                    Image(systemName: checkpoint.isFineTune ? "slider.horizontal.3" : "chart.xyaxis.line")
                        .foregroundStyle(theme.primary)
                    VStack(alignment: .leading, spacing: 2) {
                        Text(checkpoint.runId).font(.zorp(13, weight: .semibold, relativeTo: .headline))
                        Text(detail(checkpoint)).font(.caption).foregroundStyle(theme.muted)
                    }
                    Spacer()
                    Button("Show in Finder") {
                        NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: checkpoint.checkpointDir)])
                    }
                    .buttonStyle(ZorpPillButtonStyle())
                    if checkpoint.chats {
                        Button("Use in Chat") {
                            Task { if await model.useInChat(checkpoint, in: app) { app.mode = .chat } }
                        }
                        .buttonStyle(ZorpPrimaryButtonStyle())
                    } else {
                        Text("Trained on synthetic tokens: no tokenizer to chat with")
                            .font(.caption).foregroundStyle(theme.muted)
                    }
                }
                .padding(.vertical, 2)
                .listRowBackground(Color.clear)
            }
            .scrollContentBackground(.hidden)
            .overlay {
                if model.checkpoints.isEmpty {
                    ContentUnavailableView("No models yet", systemImage: "shippingbox",
                                           description: Text("Fine-tune or pretrain one, and it shows up here."))
                }
            }
        }
        .padding()
    }

    private func detail(_ c: CheckpointMetadata) -> String {
        let what = c.isFineTune ? "Fine-tune of \(c.baseModel ?? "a base model")" : "Pretrained here"
        return "\(what) · step \(c.step) · loss \(String(format: "%.3f", c.loss)) · \(c.createdAtIso.prefix(10))"
    }
}

/// The loss chart's colours: training solid in the accent, held-out dashed
/// in `soft`. Shared by fine-tune and pretrain runs.
enum LossChart {
    static func scale(_ theme: ZorpTheme) -> KeyValuePairs<String, Color> {
        ["Training": theme.accent, "Held out": theme.soft]
    }

    static func color(_ series: String, _ theme: ZorpTheme) -> Color {
        series == "Held out" ? theme.soft : theme.accent
    }

    static func stroke(_ series: String) -> StrokeStyle {
        series == "Held out"
            ? StrokeStyle(lineWidth: 1.5, dash: [4, 4])
            : StrokeStyle(lineWidth: 2.5, lineCap: .round)
    }
}
