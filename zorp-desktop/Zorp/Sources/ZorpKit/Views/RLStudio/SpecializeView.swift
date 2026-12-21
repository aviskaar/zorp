import SwiftUI

/// Specialize (ADR 0158): pick a file, say what the model should do, and walk
/// the steps. Each step's button is live only when the server says the
/// steps before it are done; when it refuses, what is missing is shown.
struct SpecializePane: View {
    @Bindable var app: AppState
    @Environment(\.zorpTheme) private var theme
    private var studio: DevModeModel { app.studio }
    private var client: ZorpClient { app.studio.client }

    @AppStorage("rlstudio.specialize.session") private var sessionId = ""
    @State private var view: SpecView?
    @State private var sessions: [SpecSummary] = []
    @State private var baseModels: [String] = []
    @State private var goal = ""
    @State private var dataPath = ""
    @State private var draft: SpecPlan?
    @State private var labelsText = ""
    @State private var problems: [String] = []
    @State private var blocked: [String] = []
    @State private var busy: String?

    private var session: SpecSession? { view?.session }
    private func approved(_ what: String) -> Bool { session?.approvals.contains(what) ?? false }
    private var running: Bool { session?.running != nil || (view?.trainingRunning ?? false) && session?.runId != nil && view?.final == nil }

    /// The step whose page is on screen when the person picked one from
    /// the stepper; nil follows the step that is next.
    @State private var picked: Int?

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 22) {
                StudioHeader(eyebrow: "RL Studio · Fine-tune", title: title) {
                    RunActions(app: app, runId: session?.runId, isLive: liveRun)
                    if session != nil {
                        Button("New run") {
                            sessionId = ""; view = nil; draft = nil; problems = []; blocked = []; picked = nil
                        }
                        .buttonStyle(ZorpLargePillStyle())
                    }
                }
                stepper
                if sessionId.isEmpty {
                    intro
                    start
                } else if session == nil {
                    ProgressView().controlSize(.small)
                } else {
                    if let error = session?.error {
                        Label(error, systemImage: "exclamationmark.triangle").foregroundStyle(theme.danger)
                            .font(.zorp(13))
                            .textSelection(.enabled)
                    }
                    if !blocked.isEmpty {
                        Label("Not yet: " + blocked.joined(separator: "; "), systemImage: "lock")
                            .font(.zorp(13))
                            .foregroundStyle(theme.warning)
                    }
                    page
                }
            }
            .padding(.top, 28)
            .padding(.horizontal, 32)
            .padding(.bottom, 32)
        }
        .task {
            baseModels = (try? await client.specBaseModels()) ?? []
            sessions = (try? await client.specList()) ?? []
        }
        .task(id: sessionId) {
            picked = nil
            if sessionId.isEmpty {
                view = nil
            } else if view?.session?.id != sessionId {
                view = nil; draft = nil
                await refresh()
            }
            // Poll while a step runs in the background, then stop.
            while !Task.isCancelled {
                try? await Task.sleep(for: .seconds(2))
                if running { await refresh() }
            }
        }
    }

    /// Whether the studio's one live stream is this session's run, so its
    /// curve and Stop belong on this page.
    private var liveRun: Bool {
        guard let runId = session?.runId else { return false }
        return (view?.trainingRunning ?? false) || studio.runId == runId
    }

    private var title: String {
        guard let session else { return "New run" }
        return session.runId ?? session.goal
    }

    // MARK: Sections

    private var intro: some View {
        Text("Give Zorp a dataset and say what the model should do. It checks the data, proposes a plan, splits the rows so nothing leaks into the test set, scores the base model, trains, and keeps the tuned model only if it scores higher.")
            .font(.zorp(13)).foregroundStyle(theme.muted)
            .fixedSize(horizontal: false, vertical: true)
    }

    /// The page for the step on screen.
    @ViewBuilder private var page: some View {
        switch picked ?? activeStep ?? 5 {
        case 0:
            card("Your data and goal", done: true) {
                LabeledContent("Goal") { Text(session?.goal ?? "").foregroundStyle(theme.text) }
                LabeledContent("Data file") {
                    Text(session?.dataPath ?? "").font(.zorpMono(12)).foregroundStyle(theme.text).textSelection(.enabled)
                }
            }
        case 1: dataCard
        case 2: planCard; splitCard
        case 3:
            if session?.runId == nil {
                baselineCard
                trainCard
            } else if liveRun {
                RunView(app: app, details: runDetails, total: view?.training?.iters, showLive: false)
            } else {
                trainCard
            }
        default:
            baselineCard
            resultCard
        }
    }

    private var runDetails: [(String, String)] {
        var rows: [(String, String)] = []
        if let plan = view?.plan { rows.append(("Base model", plan.baseModel)) }
        if let train = view?.split?.rows["train"] { rows.append(("Ready to train on", "\(train.formatted()) rows")) }
        if let plan = view?.plan {
            rows.append(("Target column", plan.targetColumn))
            rows.append(("Metric", metricName(plan.metric)))
        }
        if let t = view?.training {
            rows.append(("Learning rate", Self.rate(t.learningRate)))
            rows.append(("Batch size", "\(t.batchSize)"))
        }
        return rows
    }

    private var start: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text("Your data and goal").font(.zorp(14, weight: .semibold, relativeTo: .headline))
            TextField("What should the model do?", text: $goal, prompt: Text("Flag text messages that are scams"))
            HStack {
                TextField("Data file (.csv or .jsonl)", text: $dataPath)
                Button("Choose…") { if let p = FilePicker.file(types: ["csv", "jsonl"]) { dataPath = p } }
            }
            Button("Check the data") { Task { await create() } }
                .buttonStyle(ZorpPrimaryButtonStyle())
                .disabled(goal.trimmingCharacters(in: .whitespaces).isEmpty || dataPath.isEmpty || busy != nil)
            if !sessions.isEmpty {
                Divider()
                Text("Earlier sessions").font(.zorp(13, weight: .semibold, relativeTo: .headline))
                ForEach(sessions) { s in
                    HStack {
                        Text(s.goal).lineLimit(1)
                        Text(s.stage).font(.caption).foregroundStyle(theme.muted)
                        Spacer()
                        Button("Open") { sessionId = s.id; Task { await refresh() } }
                            .buttonStyle(ZorpPillButtonStyle())
                    }
                }
            }
        }
        .font(.zorp(13))
        .zorpPanel(padding: 20)
    }

    private var dataCard: some View {
        card("Data", done: approved("data")) {
            if let eda = view?.eda {
                Text("\(eda.rows) rows · \(eda.duplicateRows) exact duplicates · \(session?.dataPath ?? "")")
                    .font(.callout).textSelection(.enabled)
                ForEach(eda.columns.keys.sorted(), id: \.self) { name in
                    let c = eda.columns[name]!
                    HStack(alignment: .top) {
                        Text(name).bold().frame(width: 140, alignment: .leading)
                        Text("\(c.distinct) distinct · \(c.missing) missing · ~\(c.lengthP50) chars")
                            .foregroundStyle(theme.muted)
                        if let counts = c.labelCounts {
                            Text(counts.sorted { $0.value > $1.value }.map { "\($0.key): \($0.value)" }.joined(separator: ", "))
                        }
                    }
                    .font(.callout)
                }
                if !eda.candidateGroupKeys.isEmpty {
                    Text("Rows repeat in \(eda.candidateGroupKeys.joined(separator: ", ")): rows sharing a value should stay in one split.")
                        .font(.caption).foregroundStyle(.secondary)
                }
                if !approved("data") {
                    Button("The data looks right") { Task { await act { try await client.specApprove(sessionId, what: "data") } } }
                }
            } else {
                ProgressView().controlSize(.small)
            }
        }
    }

    private var planCard: some View {
        card("Plan", done: approved("plan")) {
            if let note = session?.agentNote {
                Text(note).font(.callout).padding(8)
                    .background(theme.primary.opacity(0.08), in: RoundedRectangle(cornerRadius: 10, style: .continuous))
                    .textSelection(.enabled)
            }
            if draft == nil {
                HStack {
                    Button("Ask Zorp for a plan") { Task { await askForPlan() } }
                        .buttonStyle(ZorpPrimaryButtonStyle())
                        .disabled(busy != nil || view?.eda == nil || session?.runId != nil)
                    if busy == "plan" { ProgressView().controlSize(.small); Text("Asking your chat model…").foregroundStyle(theme.muted) }
                }
            }
            if let binding = Binding($draft) {
                planEditor(binding)
            }
            ForEach(problems, id: \.self) { p in
                Label(p, systemImage: "xmark.circle").foregroundStyle(theme.danger).font(.callout)
            }
        }
    }

    @ViewBuilder private func planEditor(_ plan: Binding<SpecPlan>) -> some View {
        let locked = session?.runId != nil
        let columns = view?.eda?.columns.keys.sorted() ?? []
        Picker("Task", selection: plan.task) {
            Text("Pick a label").tag("classify")
            Text("Write text").tag("generate")
        }
        .pickerStyle(.radioGroup).horizontalRadioGroupLayout()
        LabeledContent("Text column") { columnPicker(plan.textColumn, columns) }
        LabeledContent("Target column") { columnPicker(plan.targetColumn, columns) }
        LabeledContent("Group column") {
            Picker("Group column", selection: Binding(get: { plan.wrappedValue.groupColumn ?? "" },
                                                       set: { plan.wrappedValue.groupColumn = $0.isEmpty ? nil : $0 })) {
                Text("None").tag("")
                ForEach(columns, id: \.self) { Text($0).tag($0) }
            }
            .pickerStyle(.radioGroup).horizontalRadioGroupLayout().labelsHidden()
        }
        if plan.wrappedValue.task == "classify" {
            TextField("Labels, comma separated", text: $labelsText)
        }
        LabeledContent("Metric") {
            Picker("Metric", selection: plan.metric) {
                if plan.wrappedValue.task == "classify" {
                    Text("macro-F1").tag("macro_f1")
                } else {
                    Text("token F1").tag("token_f1")
                    Text("ROUGE-L").tag("rouge_l")
                }
            }
            .pickerStyle(.radioGroup).horizontalRadioGroupLayout().labelsHidden()
        }
        LabeledContent("Base model") {
            Picker("Base model", selection: plan.baseModel) {
                ForEach(baseModels, id: \.self) { Text($0).tag($0) }
            }
            .pickerStyle(.radioGroup).labelsHidden()
        }
        Text("Instruction put before each row").font(.caption).foregroundStyle(.secondary)
        TextEditor(text: plan.instruction).font(.body).frame(height: 60)
            .scrollContentBackground(.hidden)
            .padding(4)
            .background(theme.bg, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
            .overlay(RoundedRectangle(cornerRadius: 8, style: .continuous).strokeBorder(theme.border))
        HStack {
            Button("Save plan") { Task { await savePlan() } }.disabled(locked || busy != nil)
            Button("Ask again") { Task { await askForPlan() } }.disabled(locked || busy != nil)
            if view?.plan != nil && !approved("plan") && view?.plan == draftWithLabels {
                Button("Approve plan") { Task { await act { try await client.specApprove(sessionId, what: "plan") } } }
                    .buttonStyle(ZorpPrimaryButtonStyle())
            }
            if view?.plan != nil && view?.plan != draftWithLabels {
                Text("Unsaved changes").font(.caption).foregroundStyle(theme.warning)
            }
        }
    }

    private func columnPicker(_ selection: Binding<String>, _ columns: [String]) -> some View {
        Picker("", selection: selection) {
            ForEach(columns, id: \.self) { Text($0).tag($0) }
        }
        .pickerStyle(.radioGroup).horizontalRadioGroupLayout().labelsHidden()
    }

    private var splitCard: some View {
        card("Split", done: view?.split != nil) {
            if let split = view?.split {
                Text(["train", "val", "test"].map { "\($0): \(split.rows[$0] ?? 0) rows, \(split.groups[$0] ?? 0) groups" }.joined(separator: " · "))
                    .font(.callout)
                let shared = split.overlap.values.reduce(0, +)
                Label(shared == 0 ? "No group appears in two splits" : "\(shared) groups appear in two splits",
                      systemImage: shared == 0 ? "checkmark.seal" : "xmark.octagon")
                    .foregroundStyle(shared == 0 ? theme.ok : theme.danger)
                let dropped = (split.droppedDuplicatesOrEmpty ?? 0) + (split.droppedConflictingTexts ?? 0)
                if dropped > 0 {
                    Text("Dropped \(split.droppedDuplicatesOrEmpty ?? 0) duplicate or empty rows and \(split.droppedConflictingTexts ?? 0) texts with two different labels.")
                        .font(.caption).foregroundStyle(.secondary)
                }
                ForEach(split.warnings, id: \.self) { Text($0).font(.caption).foregroundStyle(theme.warning) }
            }
            if view?.baseline == nil {
                stepButton(view?.split == nil ? "Split the data" : "Split again", "split", enabledAt: "split")
            }
        }
    }

    private var baselineCard: some View {
        card("Base model", done: view?.baseline != nil) {
            if let b = view?.baseline {
                Text("\(metricName(b.metric)) \(fmt(b.value)) on \(b.rows) test rows")
                    .font(.title3)
                if let acc = b.accuracy { Text("Accuracy \(fmt(acc)) · \(b.unparseable ?? 0) answers that named no label").font(.callout) }
                if let floor = b.majorityClassMacroF1 {
                    Text("Always answering the commonest label would score \(fmt(floor)).").font(.caption).foregroundStyle(theme.muted)
                }
            } else if session?.running == "baseline" {
                HStack { ProgressView().controlSize(.small); Text("Scoring the base model on the test rows…") }
            } else {
                stepButton("Score the base model", "baseline", enabledAt: "baselined")
            }
        }
    }

    private var trainCard: some View {
        card("Train", done: session?.runId != nil && !(view?.trainingRunning ?? false)) {
            if let t = view?.training, view?.baseline != nil, session?.runId == nil {
                Text("LoRA on \(view?.plan?.baseModel ?? ""): \(t.iters) steps, batch \(t.batchSize), learning rate \(String(format: "%g", t.learningRate)). The checkpoint with the lowest validation loss is kept.")
                    .font(.callout)
                Button("Approve and train") {
                    Task {
                        if !approved("train") { await act { try await client.specApprove(sessionId, what: "train") } }
                        await act { try await client.specStep(sessionId, "train") }
                        await studio.load()
                    }
                }
                .buttonStyle(ZorpPrimaryButtonStyle())
                .disabled(busy != nil || studio.training)
            } else if session?.runId != nil {
                if view?.trainingRunning ?? false, view?.final == nil {
                    HStack {
                        ProgressView().controlSize(.small)
                        if case .step(let step, let loss, _, _, _, _, _, _, _)? = studio.lastStep {
                            Text("Training… step \(step) of \(view?.training?.iters ?? 0), loss \(String(format: "%.3f", loss))")
                        } else {
                            Text("Training…")
                        }
                    }
                    if case .step(let step, _, _, _, _, _, _, _, _)? = studio.lastStep, let iters = view?.training?.iters, iters > 0 {
                        ProgressView(value: Double(min(step, iters)), total: Double(iters))
                            .tint(theme.primary)
                    }
                } else {
                    Text("Trained: \(session?.runId ?? "")").font(.callout)
                }
            }
        }
    }

    private var resultCard: some View {
        card("Result", done: view?.final != nil) {
            if let f = view?.final {
                Text("\(metricName(f.metric)): base \(fmt(f.base)) → tuned \(fmt(f.tuned))").font(.title3)
                if f.kept == "tuned" {
                    Label("The tuned model is better by \(fmt(f.gain)). Keep it.", systemImage: "checkmark.seal.fill")
                        .foregroundStyle(theme.ok)
                    Button("Use in Chat") { Task { await useInChat(f.runId) } }
                        .buttonStyle(ZorpPrimaryButtonStyle())
                } else {
                    Label("Tuning did not beat the base model, so the base model is kept.", systemImage: "arrow.uturn.backward")
                        .foregroundStyle(theme.warning)
                }
            } else if session?.running == "final" {
                HStack { ProgressView().controlSize(.small); Text("Scoring the tuned model on the same test rows…") }
            } else if session?.runId != nil, !(view?.trainingRunning ?? false) {
                stepButton("Score the tuned model", "evaluate", enabledAt: "evaluated")
            }
        }
    }

    // MARK: Pieces

    private func card(_ title: String, done: Bool, @ViewBuilder content: () -> some View) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 8) {
                Text(title)
                    .font(.zorp(14, weight: .semibold, relativeTo: .headline))
                    .foregroundStyle(theme.text)
                if done {
                    Image(systemName: "checkmark")
                        .font(.system(size: 9, weight: .bold))
                        .foregroundStyle(theme.ok)
                        .frame(width: 18, height: 18)
                        .background(Circle().fill(theme.ok.opacity(0.18)))
                        .accessibilityLabel("Done")
                }
            }
            content()
        }
        .font(.zorp(13))
        .zorpPanel(padding: 20)
    }

    /// The run's six steps. A step is done when the server's files say so;
    /// Use in Chat is never "done" because chat can move on.
    private var steps: [(title: String, done: Bool)] {
        [("Start here", session != nil),
         ("Check the data", approved("data")),
         ("Plan", approved("plan") && view?.split != nil),
         ("Train", session?.runId != nil && !(view?.trainingRunning ?? false)),
         ("Score", view?.final != nil),
         ("Use in Chat", false)]
    }

    private var activeStep: Int? { steps.firstIndex { !$0.done } }

    /// The steps as a page-wide row of pills: done ones ticked, the next one
    /// filled. A step already reached opens its page.
    private var stepper: some View {
        let steps = self.steps
        let active = activeStep ?? 5
        let shown = picked ?? active
        return HStack(spacing: 4) {
            ForEach(Array(steps.enumerated()), id: \.offset) { index, step in
                let isShown = index == shown
                Button {
                    picked = index == active ? nil : index
                } label: {
                    HStack(spacing: 8) {
                        Group {
                            if step.done && !isShown {
                                Image(systemName: "checkmark").font(.system(size: 9, weight: .bold))
                                    .foregroundStyle(theme.ok)
                                    .frame(width: 18, height: 18)
                                    .background(Circle().fill(theme.ok.opacity(0.18)))
                            } else {
                                Text("\(index + 1)").font(.zorp(10, weight: .semibold))
                                    .foregroundStyle(isShown ? theme.primary : theme.faint)
                                    .frame(width: 18, height: 18)
                                    .background(Circle().fill(isShown ? theme.onPrimary : .clear))
                                    .overlay(Circle().strokeBorder(isShown ? .clear : theme.border))
                            }
                        }
                        Text(step.title)
                            .font(.zorp(12.5, weight: isShown ? .semibold : .regular, relativeTo: .caption))
                            .foregroundStyle(isShown ? theme.onPrimary : step.done || index == active ? theme.muted : theme.faint)
                            .lineLimit(1)
                    }
                    .frame(maxWidth: .infinity)
                    .frame(height: 34)
                    .background(Capsule().fill(isShown ? theme.primary : .clear))
                    .contentShape(Capsule())
                }
                .buttonStyle(.plain)
                // Not .disabled: that would dim the step that is current.
                .allowsHitTesting(session != nil && index <= active)
                .accessibilityLabel("Step \(index + 1), \(step.title), \(step.done ? "done" : index == active ? "current" : "not started")")
                .accessibilityAddTraits(isShown ? .isSelected : [])
            }
        }
        .padding(4)
        .background(Capsule().fill(theme.surface))
        .overlay(Capsule().strokeBorder(theme.border.opacity(0.85)))
    }

    private func stepButton(_ title: String, _ step: String, enabledAt stage: String) -> some View {
        let gate = view?.gatesMissing(stage) ?? ["…"]
        return HStack {
            Button(title) { Task { await act { try await client.specStep(sessionId, step) } } }
                .disabled(busy != nil || running || !gate.isEmpty)
            if busy == step { ProgressView().controlSize(.small) }
            if !gate.isEmpty { Text("Needs " + gate.joined(separator: ", ")).font(.caption).foregroundStyle(theme.muted) }
        }
    }

    /// A learning rate as people write one: 2e-4, not 0.0002.
    static func rate(_ x: Double) -> String {
        guard x > 0, x < 0.01 else { return String(format: "%g", x) }
        let exponent = Int(floor(log10(x)))
        let mantissa = x / pow(10, Double(exponent))
        return String(format: "%ge%d", (mantissa * 100).rounded() / 100, exponent)
    }

    private func fmt(_ x: Double) -> String { String(format: "%.3f", x) }

    private func metricName(_ m: String) -> String {
        ["macro_f1": "Macro-F1", "token_f1": "Token F1", "rouge_l": "ROUGE-L"][m] ?? m
    }

    private var draftWithLabels: SpecPlan? {
        guard var d = draft else { return nil }
        if d.task == "classify" {
            d.labels = labelsText.split(separator: ",").map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty }
        } else {
            d.labels = []
        }
        return d
    }

    // MARK: Actions

    /// Show what the server answered. A plan it returned replaces the draft
    /// only when this was a plan request: a refresh never overwrites edits.
    private func apply(_ v: SpecView, takePlan: Bool = false) {
        problems = v.problems ?? []
        blocked = v.missing ?? []
        if v.status == "error" { studio.message = v.error; return }
        if let p = v.plan, takePlan || draft == nil {
            draft = p
            labelsText = p.labels.joined(separator: ", ")
        }
        if v.session != nil { view = v }
    }

    private func refresh() async {
        guard !sessionId.isEmpty else { return }
        do {
            let v = try await client.specShow(sessionId)
            if v.status == "error" { sessionId = ""; view = nil; return }
            view = v
            if draft == nil, let p = v.plan { draft = p; labelsText = p.labels.joined(separator: ", ") }
        } catch {
            studio.message = error.localizedDescription
        }
    }

    private func act(_ step: String = "step", _ call: () async throws -> SpecView) async {
        busy = busy ?? step
        defer { if busy == step { busy = nil } }
        do { apply(try await call()) } catch { studio.message = error.localizedDescription }
    }

    private func create() async {
        busy = "create"
        defer { busy = nil }
        do {
            let v = try await client.specCreate(dataPath: dataPath, goal: goal)
            if let id = v.session?.id { sessionId = id; draft = nil }
            apply(v)
        } catch { studio.message = error.localizedDescription }
    }

    private func askForPlan() async {
        busy = "plan"
        defer { busy = nil }
        do { apply(try await client.specPlan(sessionId, plan: nil), takePlan: true) } catch { studio.message = error.localizedDescription }
    }

    private func savePlan() async {
        busy = "save"
        defer { busy = nil }
        do { apply(try await client.specPlan(sessionId, plan: draftWithLabels), takePlan: true) } catch { studio.message = error.localizedDescription }
    }

    private func useInChat(_ runId: String) async {
        await studio.load()
        guard let checkpoint = studio.checkpoints.first(where: { $0.isFineTune && $0.runId == runId }) else {
            studio.message = "The tuned model is not in Models yet. Open Models and refresh."
            return
        }
        if await studio.useInChat(checkpoint, in: app) { app.mode = .chat }
    }
}

extension SpecView {
    /// What the server says is missing before `stage` may run.
    func gatesMissing(_ stage: String) -> [String]? {
        gates?.first { $0.stage == stage }?.missing
    }
}
