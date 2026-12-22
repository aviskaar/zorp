import AppKit
import Charts
import SwiftUI
import UniformTypeIdentifiers

struct EnvironmentTab: View {
    var model: DevModeModel
    @State private var datasetPath = ""
    @State private var preview: String?

    var body: some View {
        Form {
            Section("Training environment") {
                LabeledContent("Status", value: model.status?.environmentStatus ?? "checking")
                if let python = model.status?.pythonPath { LabeledContent("Python", value: python) }
                Text("Runs on this Mac's GPU through MLX, in its own Python environment at ~/.zorp/training-env.")
                    .font(.caption).foregroundStyle(.secondary)
                HStack {
                    Spacer()
                    Button(model.settingUp ? "Setting up…" : "Set Up Environment") {
                        Task { await model.setUpEnvironment() }
                    }
                    .disabled(model.settingUp || model.status?.environmentStatus == "ready")
                }
            }
            Section("Dataset") {
                HStack {
                    TextField("JSONL file of documents", text: $datasetPath)
                    Button("Choose…") {
                        if let path = FilePicker.file(types: ["jsonl", "json", "txt"]) { datasetPath = path; read() }
                    }
                }
                if let preview {
                    ScrollView {
                        Text(preview).font(.system(.caption, design: .monospaced)).textSelection(.enabled)
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }
                    .frame(height: 180)
                }
            }
        }
        .formStyle(.grouped)
    }

    /// The first lines of the file, read from disk here because the file
    /// is on this Mac. Nothing is uploaded.
    private func read() {
        guard let handle = FileHandle(forReadingAtPath: datasetPath) else {
            preview = "Could not open the file."
            return
        }
        defer { try? handle.close() }
        let data = handle.readData(ofLength: 8000)
        let lines = String(decoding: data, as: UTF8.self).split(separator: "\n", omittingEmptySubsequences: true).prefix(8)
        preview = lines.joined(separator: "\n")
    }
}

struct TokenizerTab: View {
    @Bindable var model: DevModeModel
    @State private var dataset = ""
    @State private var output = ""
    @State private var vocab = 16384
    @State private var special = "<|endoftext|>,<|im_start|>,<|im_end|>,<|pad|>"
    @State private var keepMarks = false
    @State private var sample = "The quick brown fox jumps over the lazy dog."
    @State private var inspection: TokenInspection?
    @State private var busy = false

    static let vocabChoices: [(Int, String)] = [
        (4096, "4,096 (small, fast testing)"), (8192, "8,192 (medium)"),
        (16384, "16,384 (small multilingual model)"), (32768, "32,768 (standard Qwen size)"),
        (50257, "50,257 (GPT-2 size)"),
    ]

    var body: some View {
        Form {
            Section("Train a BPE tokenizer") {
                HStack {
                    TextField("Corpus (JSONL)", text: $dataset)
                    Button("Choose…") { if let p = FilePicker.file(types: ["jsonl", "json", "txt"]) { dataset = p } }
                }
                HStack {
                    TextField("Output folder", text: $output)
                    Button("Choose…") { if let p = FilePicker.folder() { output = p } }
                }
                Picker("Vocabulary", selection: $vocab) {
                    ForEach(Self.vocabChoices, id: \.0) { Text($0.1).tag($0.0) }
                }
                TextField("Special tokens (comma-separated)", text: $special)
                Toggle("Keep combining marks in words (Hindi and other Indic scripts, Thai, Arabic vowel marks)", isOn: $keepMarks)
                Text("Without it, words in scripts that write vowels as marks are cut at every vowel sign: Hindi went from 1.74 to 3.07 characters per token with it on.")
                    .font(.caption).foregroundStyle(.secondary)
                HStack {
                    Spacer()
                    Button(busy ? "Training…" : "Train Tokenizer") {
                        busy = true
                        let tokens = special.split(separator: ",").map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty }
                        Task {
                            await model.trainTokenizer(dataset: dataset, output: output, vocabSize: vocab,
                                                       specialTokens: tokens, keepCombiningMarks: keepMarks)
                            busy = false
                        }
                    }
                    .disabled(busy || dataset.isEmpty || output.isEmpty)
                }
            }
            Section("Inspect") {
                HStack {
                    TextField("Tokenizer folder", text: $model.tokenizerDir)
                    Button("Choose…") { if let p = FilePicker.folder() { model.tokenizerDir = p } }
                }
                if let n = model.tokenizerVocab {
                    LabeledContent("Vocabulary", value: n.formatted())
                }
                TextField("Text", text: $sample, axis: .vertical).lineLimit(2...4)
                HStack {
                    Spacer()
                    Button("Tokenize") {
                        Task { inspection = await model.inspect(tokenizer: model.tokenizerDir, text: sample) }
                    }
                    .disabled(model.tokenizerDir.isEmpty)
                }
                if let inspection {
                    Text("\(inspection.tokenCount) tokens for \(inspection.charCount) characters, \(String(format: "%.2f", inspection.compressionCharsPerToken)) characters per token")
                        .font(.caption)
                    FlowTokens(tokens: inspection.tokens)
                }
            }
        }
        .formStyle(.grouped)
        .scrollContentBackground(.hidden)
        .onAppear {
            if dataset.isEmpty { dataset = model.corpusPath }
            if output.isEmpty { output = model.tokenizerDir }
        }
    }
}

struct FlowTokens: View {
    let tokens: [String]
    @Environment(\.zorpTheme) private var theme

    /// A byte-level BPE token as a person reads it: the space marker `Ġ`
    /// shown as `␣` and the newline marker `Ċ` as `⏎`.
    static func readable(_ token: String) -> String {
        token.replacingOccurrences(of: "Ġ", with: "␣")
            .replacingOccurrences(of: " ", with: "␣")
            .replacingOccurrences(of: "Ċ", with: "⏎")
    }

    var body: some View {
        ScrollView {
            // ponytail: a grid, not a flow layout; a token wider than a column
            // is cut in the middle. Use a Layout that wraps if long tokens matter.
            LazyVGrid(columns: [GridItem(.adaptive(minimum: 84), spacing: 4)], alignment: .leading, spacing: 4) {
                ForEach(Array(tokens.enumerated()), id: \.offset) { index, token in
                    Text(Self.readable(token))
                        .font(.system(.caption, design: .monospaced))
                        .lineLimit(1)
                        .truncationMode(.middle)
                        .padding(.horizontal, 4).padding(.vertical, 2)
                        .background(theme.primary.opacity(index.isMultiple(of: 2) ? 0.12 : 0.24))
                        .clipShape(RoundedRectangle(cornerRadius: 4))
                }
            }
        }
        .frame(maxHeight: 160)
    }
}

/// Pick a built-in recipe and change any part of it; Pretrain trains the
/// recipe as it stands here.
struct ArchitectureTab: View {
    @Bindable var model: DevModeModel
    @Environment(\.zorpTheme) private var theme

    var body: some View {
        if let recipe = model.recipe {
            let p = recipe.parameters
            Form {
                Section("Recipe") {
                    Picker("Start from", selection: Binding(
                        get: { model.recipes.first { $0.name == recipe.name }?.name ?? "" },
                        set: { name in model.recipe = model.recipes.first { $0.name == name } })) {
                        ForEach(model.recipes) { Text("\($0.name) · \(Self.count($0.parameters.totalParams))").tag($0.name) }
                        if !model.recipes.contains(where: { $0.name == recipe.name }) { Text("Edited").tag("") }
                    }
                    .pickerStyle(.radioGroup)
                    TextField("Name", text: field(\.name))
                    LabeledContent("Family", value: recipe.family)
                }
                Section("Shape") {
                    number("Layers", \.numHiddenLayers, step: 1)
                    number("Hidden size", \.hiddenSize, step: 64)
                    number("MLP size", \.intermediateSize, step: 64)
                    number("Attention heads", \.numAttentionHeads, step: 1)
                    number("Key/value heads", \.numKeyValueHeads, step: 1)
                    number("Vocabulary", \.vocabSize, step: 1024)
                    number("Context (tokens)", \.maxPositionEmbeddings, step: 256)
                    Toggle("QK RMSNorm", isOn: field(\.qkNorm))
                    Toggle("Tie word embeddings", isOn: field(\.tieWordEmbeddings))
                    if recipe.hiddenSize % max(recipe.numAttentionHeads, 1) != 0
                        || recipe.numAttentionHeads % max(recipe.numKeyValueHeads, 1) != 0 {
                        Label("Hidden size must divide by the heads, and heads by the key/value heads.", systemImage: "exclamationmark.triangle")
                            .foregroundStyle(theme.warning)
                    }
                }
                Section("Parameters") {
                    Chart {
                        BarMark(x: .value("Count", p.embeddingParams), y: .value("Part", "Embeddings"))
                        BarMark(x: .value("Count", p.attentionParams), y: .value("Part", "Attention"))
                        BarMark(x: .value("Count", p.mlpParams), y: .value("Part", "MLP"))
                        BarMark(x: .value("Count", p.normParams), y: .value("Part", "Norms"))
                    }
                    .foregroundStyle(theme.primary)
                    .frame(height: 140)
                    LabeledContent("Total", value: Self.count(p.totalParams))
                }
            }
            .formStyle(.grouped)
            .scrollContentBackground(.hidden)
        } else {
            ContentUnavailableView("No recipes", systemImage: "square.stack.3d.up")
        }
    }

    private func field<T>(_ key: WritableKeyPath<ArchitectureRecipe, T>) -> Binding<T> {
        Binding(get: { model.recipe![keyPath: key] }, set: { model.recipe![keyPath: key] = $0 })
    }

    private func number(_ label: String, _ key: WritableKeyPath<ArchitectureRecipe, Int>, step: Int) -> some View {
        LabeledContent(label) {
            HStack {
                TextField(label, value: field(key), format: .number.grouping(.never))
                    .labelsHidden().multilineTextAlignment(.trailing).frame(width: 90)
                Stepper(label, value: field(key), in: 1...1_000_000, step: step).labelsHidden()
            }
        }
    }

    static func count(_ n: Int) -> String {
        let d = Double(n)
        if d >= 1e9 { return String(format: "%.2fB", d / 1e9) }
        if d >= 1e6 { return String(format: "%.1fM", d / 1e6) }
        return "\(n)"
    }
}

/// Settings a built-in recipe was trained with, filled in when it is picked.
struct PretrainSettings: Equatable {
    var batch = 4
    var learningRate = 3e-4
    var warmup = 50
    var seqLen = 512
    var gradClip = 1.0
    var maxTokens = 500_000_000
    var checkpointEvery = 500
    /// The recipe these were suggested for; picking another refills them.
    var recipe = ""

    static func suggested(for recipe: String) -> PretrainSettings {
        switch recipe {
        // ScamLens System One: batch 128 x 256 tokens, 8e-4 peak, 600 warmup,
        // clip 1.0, 1.0B tokens (one M4 Pro, 64 GB: 26.6 GB on the GPU).
        case "system-one-42m":
            return PretrainSettings(batch: 128, learningRate: 8e-4, warmup: 600, seqLen: 256, gradClip: 1.0,
                                    maxTokens: 1_000_000_000, recipe: recipe)
        default:
            return PretrainSettings(recipe: recipe)
        }
    }
}

struct PretrainTab: View {
    @Bindable var model: DevModeModel
    @Environment(\.zorpTheme) private var theme
    @State private var start = "fresh"
    @State private var from = ""
    @State private var seed = ""
    @State private var cacheLimit = ""
    @State private var runName = ""
    @State private var keepTokens = true

    private var pretrained: [CheckpointMetadata] { model.checkpoints.filter { !$0.isFineTune } }
    /// Kept on the model, so leaving the pane does not lose what was typed.
    private var settings: Binding<PretrainSettings> { $model.pretrain }

    var body: some View {
        HStack(alignment: .top, spacing: 16) {
            Form {
                Section("Model") {
                    LabeledContent("Recipe") {
                        Text("\(model.recipe?.name ?? "—") · \(ArchitectureTab.count(model.recipe?.parameters.totalParams ?? 0))")
                    }
                    Picker("Use", selection: Binding(
                        get: { model.recipes.first { $0.name == model.recipe?.name }?.name ?? "" },
                        set: { name in
                            model.recipe = model.recipes.first { $0.name == name }
                            model.pretrain = .suggested(for: name)
                        })) {
                        ForEach(model.recipes) { Text("\($0.name) · \(ArchitectureTab.count($0.parameters.totalParams))").tag($0.name) }
                        if model.recipes.first(where: { $0.name == model.recipe?.name }) == nil { Text("Edited in Architecture").tag("") }
                    }
                    .pickerStyle(.radioGroup)
                }
                Section("Data") {
                    HStack {
                        TextField("Tokenizer folder", text: $model.tokenizerDir)
                        Button("…") { if let p = FilePicker.folder() { model.tokenizerDir = p } }
                    }
                    HStack {
                        TextField("Corpus (JSONL)", text: $model.corpusPath)
                        Button("…") { if let p = FilePicker.file(types: ["jsonl", "json", "txt"]) { model.corpusPath = p } }
                    }
                    if model.tokenizerDir.isEmpty || model.corpusPath.isEmpty {
                        Text("Without both a tokenizer and a corpus the run trains on synthetic tokens, says so, and cannot be chatted with.")
                            .font(.caption).foregroundStyle(theme.warning)
                    }
                    if let have = model.tokenizerVocab, let want = model.recipe?.vocabSize, have != want {
                        HStack {
                            Text("The tokenizer has \(have.formatted()) tokens; the recipe expects \(want.formatted()). \(have > want ? "Tokens past the recipe's vocabulary are dropped." : "Part of the embedding table is never used.")")
                                .font(.caption).foregroundStyle(theme.warning)
                            Button("Use \(have.formatted())") { model.recipe?.vocabSize = have }
                        }
                    }
                }
                Section("Start") {
                    Picker("Start", selection: $start) {
                        Text("Fresh run").tag("fresh")
                        Text("Continue a checkpoint").tag("resume")
                        Text("From a checkpoint's weights").tag("init")
                    }
                    .pickerStyle(.radioGroup)
                    if start != "fresh" {
                        Picker("Checkpoint", selection: $from) {
                            Text("Choose…").tag("")
                            ForEach(pretrained) { Text("\($0.runId) · step \($0.step) · loss \(String(format: "%.3f", $0.loss))").tag($0.checkpointDir) }
                        }
                        Text(start == "resume"
                             ? "Carries on the same run: its optimizer, schedule and token count. Needs the same recipe."
                             : "Continued pretraining: the weights, with a fresh optimizer and schedule. Needs the same recipe.")
                            .font(.caption).foregroundStyle(.secondary)
                    }
                }
                Section("Settings") {
                    TextField("Name", text: $runName, prompt: Text("run-…"))
                    LabeledContent("Batch") {
                        TextField("", value: settings.batch, format: .number.grouping(.never)).multilineTextAlignment(.trailing)
                    }
                    LabeledContent("Window (tokens)") { Stepper("\(settings.wrappedValue.seqLen)", value: settings.seqLen, in: 16...8192, step: 16) }
                    LabeledContent("Peak learning rate") {
                        TextField("", value: settings.learningRate, format: .number).multilineTextAlignment(.trailing)
                    }
                    LabeledContent("Warmup steps") { Stepper("\(settings.wrappedValue.warmup)", value: settings.warmup, in: 0...100_000, step: 50) }
                    LabeledContent("Tokens to train") {
                        TextField("", value: settings.maxTokens, format: .number).multilineTextAlignment(.trailing)
                    }
                    LabeledContent("Checkpoint every (steps)") {
                        TextField("", value: settings.checkpointEvery, format: .number.grouping(.never)).multilineTextAlignment(.trailing)
                    }
                    DisclosureGroup("Advanced") {
                        LabeledContent("Gradient clip") {
                            TextField("", value: settings.gradClip, format: .number).multilineTextAlignment(.trailing)
                        }
                        Toggle("Keep the encoded corpus for the next run", isOn: $keepTokens)
                        TextField("Seed", text: $seed, prompt: Text("random"))
                        TextField("Cache cap (GB)", text: $cacheLimit, prompt: Text("none"))
                        Text("Caps MLX's buffer cache. Uncapped evaluation once held 50 GB.").font(.caption).foregroundStyle(.secondary)
                    }
                }
                Section {
                    HStack {
                        Button("Start") { Task { await begin() } }
                            .buttonStyle(ZorpPrimaryButtonStyle())
                            .disabled(model.training || model.recipe == nil || (start != "fresh" && from.isEmpty))
                        if model.training {
                            Button(model.paused ? "Resume" : "Pause") {
                                Task { if model.paused { await model.resume() } else { await model.pause() } }
                            }
                            .buttonStyle(ZorpPillButtonStyle())
                            Button("Stop", role: .destructive) { Task { await model.stop() } }
                                .buttonStyle(ZorpPillButtonStyle())
                        }
                    }
                }
            }
            .formStyle(.grouped)
            .scrollContentBackground(.hidden)
            .frame(width: 380)

            PretrainRunView(model: model)
        }
        .onAppear {
            if let name = model.recipe?.name, model.pretrain.recipe != name { model.pretrain = .suggested(for: name) }
        }
    }

    private func begin() async {
        let name = runName.trimmingCharacters(in: .whitespaces)
        var config = TrainingJobConfig(runId: name.isEmpty ? "run-\(Int(Date().timeIntervalSince1970))" : name,
                                       recipeName: model.recipe?.name ?? "")
        let settings = model.pretrain
        config.batchSize = settings.batch
        config.learningRate = settings.learningRate
        config.warmupSteps = settings.warmup
        config.maxTokens = settings.maxTokens
        config.seqLen = settings.seqLen
        config.gradClip = settings.gradClip
        config.checkpointEverySteps = settings.checkpointEvery
        config.sampleEverySteps = max(10, settings.checkpointEvery / 2)
        config.seed = Int(seed)
        config.cacheLimitGB = Double(cacheLimit)
        config.tokenizerDir = model.tokenizerDir.isEmpty ? nil : model.tokenizerDir
        config.datasetPath = model.corpusPath.isEmpty ? nil : model.corpusPath
        if keepTokens, config.datasetPath != nil {
            config.tokenCache = (NSHomeDirectory() as NSString).appendingPathComponent(".zorp/training/token-cache.u32")
        }
        if start == "resume" { config.resumeFrom = from }
        if start == "init" { config.initFrom = from }
        await model.start(config: config, recipe: model.recipe)
    }
}

/// A pretraining run as it goes: what it is training on, its training and
/// held-out loss, and what the model writes.
struct PretrainRunView: View {
    var model: DevModeModel
    @Environment(\.zorpTheme) private var theme

    private struct Point: Identifiable {
        let series: String
        let step: Int
        let loss: Double
        var id: String { "\(series)-\(step)" }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            if let info = model.info {
                HStack(spacing: 18) {
                    Metric(label: "Parameters", value: ArchitectureTab.count(info.parameters))
                    Metric(label: "Device", value: info.device)
                    Metric(label: "Training data", value: dataLine(info))
                    if let held = info.valTokens, held > 0 { Metric(label: "Held out", value: "\(held.formatted()) tokens") }
                }
                if let step = info.resumedFromStep {
                    Label("Resumed from step \(step.formatted())", systemImage: "arrow.uturn.forward").font(.callout)
                } else if let from = info.initializedFrom {
                    Label("Started from the weights of \((from as NSString).lastPathComponent)", systemImage: "arrow.down.doc").font(.callout)
                }
            }
            if case .step(let step, let loss, let lr, _, let tps, let mem, let eta, _, let peak)? = model.lastStep {
                HStack(spacing: 18) {
                    Metric(label: "Step", value: "\(step)")
                    Metric(label: "Loss", value: String(format: "%.4f", loss))
                    if let held = model.valLosses.last { Metric(label: "Held-out loss", value: String(format: "%.4f", held.loss)) }
                    Metric(label: "LR", value: String(format: "%.2e", lr))
                    Metric(label: "Tokens/s", value: String(format: "%.0f", tps))
                    Metric(label: "Memory", value: String(format: "%.1f GB", peak ?? mem))
                    Metric(label: "ETA", value: Duration.seconds(eta).formatted(.units(allowed: [.hours, .minutes], width: .narrow)))
                }
            }
            Chart(model.losses.map { Point(series: "Training", step: $0.step, loss: $0.loss) }
                  + model.valLosses.map { Point(series: "Held out", step: $0.step, loss: $0.loss) }) { p in
                LineMark(x: .value("Step", p.step), y: .value("Loss", p.loss))
                    .foregroundStyle(by: .value("Series", p.series))
                    .lineStyle(LossChart.stroke(p.series))
            }
            .chartForegroundStyleScale(LossChart.scale(theme))
            .chartYAxisLabel("Loss")
            .chartXAxisLabel("Step")
            .frame(minHeight: 200)
            .overlay {
                if model.losses.isEmpty {
                    Text(model.training ? "Waiting for the first step…" : "No run yet.").foregroundStyle(theme.muted)
                }
            }
            .padding(16)
            .zorpCard()
            if !model.samples.isEmpty {
                VStack(alignment: .leading, spacing: 8) {
                    Text("Samples (model output)").font(.zorp(14, weight: .semibold, relativeTo: .headline))
                    ScrollView {
                        VStack(alignment: .leading, spacing: 6) {
                            ForEach(Array(model.samples.enumerated()), id: \.offset) { _, sample in
                                VStack(alignment: .leading, spacing: 2) {
                                    Text("Step \(sample.step): \(sample.prompt)").font(.caption).foregroundStyle(theme.muted)
                                    Text(sample.output).font(.system(.callout, design: .monospaced)).textSelection(.enabled)
                                }
                            }
                        }
                        .frame(maxWidth: .infinity, alignment: .leading)
                    }
                    .frame(maxHeight: 140)
                }
                .padding(16)
                .zorpCard()
            }
            if !model.log.isEmpty {
                ScrollView {
                    VStack(alignment: .leading) {
                        ForEach(Array(model.log.enumerated()), id: \.offset) { _, line in
                            Text(line).font(.caption).textSelection(.enabled)
                        }
                    }
                }
                .frame(maxHeight: 80)
            }
        }
    }

    private func dataLine(_ info: RunInfo) -> String {
        switch info.data {
        case "corpus"?: return "\(info.corpusTokens.formatted()) corpus tokens" + (info.droppedTokens > 0 ? ", \(info.droppedTokens) dropped" : "")
        case "synthetic"?: return "Synthetic tokens"
        case let other?: return other
        case nil: return "Not reported"
        }
    }
}

struct Metric: View {
    let label: String
    let value: String
    @Environment(\.zorpTheme) private var theme

    var body: some View {
        VStack(alignment: .leading, spacing: 1) {
            Text(label).font(.caption2).foregroundStyle(theme.muted)
            Text(value).font(.callout).monospacedDigit()
        }
    }
}

/// Native open panels for a file or a folder.
@MainActor
enum FilePicker {
    static func file(types: [String]) -> String? {
        let panel = NSOpenPanel()
        panel.canChooseFiles = true
        panel.canChooseDirectories = false
        panel.allowsMultipleSelection = false
        panel.allowedContentTypes = types.compactMap { UTType(filenameExtension: $0) }
        return panel.runModal() == .OK ? panel.url?.path : nil
    }

    static func folder() -> String? {
        let panel = NSOpenPanel()
        panel.canChooseFiles = false
        panel.canChooseDirectories = true
        panel.canCreateDirectories = true
        panel.allowsMultipleSelection = false
        return panel.runModal() == .OK ? panel.url?.path : nil
    }
}
