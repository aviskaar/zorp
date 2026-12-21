import AppKit
import Charts
import SwiftUI

/// The toolbar control that moves the window between Chat and RL Studio.
struct ModeSwitcher: View {
    @Bindable var app: AppState

    var body: some View {
        Picker("Mode", selection: $app.mode) {
            Label("Chat", systemImage: "bubble.left.and.bubble.right").tag(AppState.Mode.chat)
            Label(assistantTitle, systemImage: "person.crop.circle.badge.clock").tag(AppState.Mode.assistant)
            Label("RL Studio", systemImage: "brain").tag(AppState.Mode.studio)
        }
        .pickerStyle(.segmented)
        .labelStyle(.titleAndIcon)
        .fixedSize()
        .help("Chat (⌘1), the Assistant (⌘2), or train your own model in RL Studio (⌘3)")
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
    private var model: DevModeModel { app.studio }

    public init(app: AppState) {
        self.app = app
    }

    public var body: some View {
        NavigationSplitView {
            List(selection: Binding(get: { app.studioSection }, set: { if let s = $0 { app.studioSection = s } })) {
                Section {
                    row(.start)
                }
                Section("Improve a model") {
                    row(.specialize)
                    row(.feedback, badge: model.newExamples)
                    row(.finetune)
                    row(.models, badge: model.checkpoints.count)
                }
                Section("Build from scratch") {
                    row(.tokenizer)
                    row(.architecture)
                    row(.pretrain)
                }
            }
            .scrollContentBackground(.hidden)
            .background(theme.chrome)
            .navigationSplitViewColumnWidth(min: 200, ideal: 220, max: 300)
        } detail: {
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
            .navigationTitle("RL Studio")
            .navigationSubtitle(app.studioSection.title)
            .safeAreaInset(edge: .bottom) {
                if let message = model.message {
                    HStack {
                        if model.training { ProgressView().controlSize(.small) }
                        Text(message).font(.callout).textSelection(.enabled)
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
        .toolbar {
            ToolbarItem(placement: .principal) { ModeSwitcher(app: app) }
        }
        .task { await model.load() }
    }

    private func row(_ section: StudioSection, badge: Int = 0) -> some View {
        Label(section.title, systemImage: section.systemImage)
            .badge(badge)
            .tag(section)
            .listRowBackground(
                RoundedRectangle(cornerRadius: 10, style: .continuous)
                    .fill(app.studioSection == section ? theme.primary.opacity(0.18) : .clear)
                    .padding(.horizontal, 8)
            )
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
                        .foregroundStyle(ready ? theme.ok : .orange)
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
    private var model: DevModeModel { app.studio }
    @AppStorage("rlstudio.baseModel") private var baseModel = "mlx-community/Qwen3-0.6B-4bit"
    @State private var source = "feedback"
    @State private var datasetPath = ""
    @State private var validationPath = ""
    @State private var method = "lora"
    @State private var steps = 100
    @State private var learningRate = "1e-5"
    @State private var runName = ""

    private var ready: Bool { model.status?.environmentStatus == "ready" }
    private var canStart: Bool {
        ready && !model.training && !baseModel.isEmpty
            && (source == "feedback" ? model.trainable > 0 : !datasetPath.isEmpty)
    }

    var body: some View {
        HStack(alignment: .top, spacing: 0) {
            Form {
                if !ready {
                    Section {
                        Label("Set up the training environment first.", systemImage: "exclamationmark.triangle")
                            .foregroundStyle(.orange)
                        Button("Go to Start Here") { app.studioSection = .start }
                    }
                }
                Section("Base model") {
                    TextField("Model", text: $baseModel, prompt: Text("Hugging Face id or folder"))
                    Text("A Hugging Face id such as mlx-community/Qwen3-0.6B-4bit, downloaded once, or a model folder on this Mac.")
                        .font(.caption).foregroundStyle(.secondary)
                }
                Section("Train on") {
                    Picker("Data", selection: $source) {
                        Text("My feedback (\(model.trainable))").tag("feedback")
                        Text("A JSONL file").tag("file")
                    }
                    .pickerStyle(.radioGroup)
                    if source == "file" {
                        HStack {
                            TextField("Training file", text: $datasetPath)
                            Button("Choose…") { if let p = FilePicker.file(types: ["jsonl"]) { datasetPath = p } }
                        }
                        HStack {
                            TextField("Validation file (optional)", text: $validationPath)
                            Button("Choose…") { if let p = FilePicker.file(types: ["jsonl"]) { validationPath = p } }
                        }
                        Text("One JSON object per line: {\"messages\": [...]} ending in the assistant's answer, or {\"prompt\": ..., \"completion\": ...}.")
                            .font(.caption).foregroundStyle(.secondary)
                    } else if model.trainable == 0 {
                        Text("Nothing to train on yet. Rate some answers in chat first.")
                            .font(.caption).foregroundStyle(.orange)
                    }
                }
                Section("Settings") {
                    Picker("Method", selection: $method) {
                        Text("LoRA adapters (fast, small)").tag("lora")
                        Text("Full fine-tune").tag("sft")
                    }
                    Stepper("Steps: \(steps)", value: $steps, in: 10...5000, step: 10)
                    TextField("Learning rate", text: $learningRate)
                    TextField("Name", text: $runName, prompt: Text(defaultName))
                }
                Section {
                    Button("Start Fine-tune") { Task { await start() } }
                        .buttonStyle(ZorpPrimaryButtonStyle())
                        .disabled(!canStart)
                }
            }
            .formStyle(.grouped)
            .scrollContentBackground(.hidden)
            .frame(width: 380)

            RunView(app: app)
                .padding()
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
        await model.startFineTune(config,
                                  dataset: fromFile ? datasetPath : nil,
                                  validation: fromFile && !validationPath.isEmpty ? validationPath : nil)
    }
}

/// The run on screen: its loss curves, and once a fine-tune finishes, the way
/// to chat with it.
struct RunView: View {
    @Bindable var app: AppState
    @Environment(\.zorpTheme) private var theme
    private var model: DevModeModel { app.studio }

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
        VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 8) {
                Text(model.runId ?? "No run yet")
                    .font(.zorp(20, weight: .semibold, relativeTo: .title2))
                    .foregroundStyle(theme.text)
                    .lineLimit(1)
                Spacer()
                if model.training {
                    Button("Stop", role: .destructive) { Task { await model.stop() } }
                        .buttonStyle(ZorpPillButtonStyle())
                }
                if let dir = runCheckpoint?.checkpointDir {
                    Button("Show in Finder") {
                        NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: dir)])
                    }
                    .buttonStyle(ZorpPillButtonStyle())
                }
            }
            VStack(alignment: .leading, spacing: 10) {
                HStack(spacing: 18) {
                    Metric(label: "Run", value: model.runId ?? "—")
                    if case .step(let step, let loss, _, _, let tps, let mem, _, _, _)? = model.lastStep {
                        Metric(label: "Step", value: "\(step)")
                        Metric(label: "Loss", value: String(format: "%.3f", loss))
                        Metric(label: "Tokens/s", value: String(format: "%.0f", tps))
                        Metric(label: "Memory", value: String(format: "%.1f GB", mem))
                    }
                    if let held = model.valLosses.last {
                        Metric(label: "Held-out loss", value: String(format: "%.3f", held.loss))
                    }
                }
                if model.training {
                    ProgressView().progressViewStyle(.linear).tint(theme.primary)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(16)
            .zorpCard()
            Chart(points) { p in
                LineMark(x: .value("Step", p.step), y: .value("Loss", p.loss))
                    .foregroundStyle(by: .value("Series", p.series))
                    .lineStyle(LossChart.stroke(p.series))
                if p.series == "Held out" {
                    PointMark(x: .value("Step", p.step), y: .value("Loss", p.loss))
                        .foregroundStyle(by: .value("Series", p.series))
                }
            }
            .chartForegroundStyleScale(LossChart.scale(theme))
            .chartYAxisLabel("Loss")
            .chartXAxisLabel("Step")
            .frame(minHeight: 220)
            .overlay {
                if points.isEmpty {
                    Text(model.training ? "Loading the model…" : "No run yet.").foregroundStyle(theme.muted)
                }
            }
            .padding(16)
            .zorpCard()
            if model.finished, model.runKind == "finetune" {
                HStack {
                    Label("Finished", systemImage: "checkmark.circle.fill").foregroundStyle(theme.ok)
                    Spacer()
                    Button("Use in Chat") { Task { await useLatest() } }
                        .buttonStyle(ZorpPrimaryButtonStyle())
                }
            }
            Spacer()
        }
    }

    private var runCheckpoint: CheckpointMetadata? {
        model.checkpoints.first { $0.runId == model.runId }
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

/// The loss chart's colours: training in the accent, held-out dashed in a
/// lighter primary. Shared by fine-tune and pretrain runs.
enum LossChart {
    static func scale(_ theme: ZorpTheme) -> KeyValuePairs<String, Color> {
        ["Training": theme.accent, "Held out": theme.primary.opacity(0.7)]
    }

    static func stroke(_ series: String) -> StrokeStyle {
        StrokeStyle(lineWidth: 2, dash: series == "Held out" ? [5, 4] : [])
    }
}
