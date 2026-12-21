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

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                header
                stepper
                if sessionId.isEmpty {
                    start
                } else if session == nil {
                    ProgressView().controlSize(.small)
                } else {
                    if let error = session?.error {
                        Label(error, systemImage: "exclamationmark.triangle").foregroundStyle(theme.danger)
                            .textSelection(.enabled)
                    }
                    if !blocked.isEmpty {
                        Label("Not yet: " + blocked.joined(separator: "; "), systemImage: "lock")
                            .foregroundStyle(.orange)
                    }
                    dataCard
                    planCard
                    splitCard
                    baselineCard
                    trainCard
                    resultCard
                }
            }
            .padding()
            .frame(maxWidth: 820, alignment: .leading)
        }
        .task {
            baseModels = (try? await client.specBaseModels()) ?? []
            sessions = (try? await client.specList()) ?? []
            if !sessionId.isEmpty { await refresh() }
        }
        .task(id: sessionId) {
            // Poll while a step runs in the background, then stop.
            while !Task.isCancelled {
                try? await Task.sleep(for: .seconds(2))
                if running { await refresh() }
            }
        }
    }

    // MARK: Sections

    private var header: some View {
        HStack(alignment: .firstTextBaseline) {
            Text("Give Zorp a dataset and say what the model should do. It checks the data, proposes a plan, splits the rows so nothing leaks into the test set, scores the base model, trains, and keeps the tuned model only if it scores higher.")
                .font(.callout).foregroundStyle(theme.muted)
            Spacer()
            if session != nil {
                Button("New") { sessionId = ""; view = nil; draft = nil; problems = []; blocked = [] }
                    .buttonStyle(ZorpPillButtonStyle())
            }
        }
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
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(16)
        .zorpCard()
    }

    private var dataCard: some View {
        card("1 · Data", done: approved("data")) {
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
        card("2 · Plan", done: approved("plan")) {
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
                Text("Unsaved changes").font(.caption).foregroundStyle(.orange)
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
        card("3 · Split", done: view?.split != nil) {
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
                ForEach(split.warnings, id: \.self) { Text($0).font(.caption).foregroundStyle(.orange) }
            }
            if view?.baseline == nil {
                stepButton(view?.split == nil ? "Split the data" : "Split again", "split", enabledAt: "split")
            }
        }
    }

    private var baselineCard: some View {
        card("4 · Base model", done: view?.baseline != nil) {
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
        card("5 · Train", done: session?.runId != nil && !(view?.trainingRunning ?? false)) {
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
        card("6 · Result", done: view?.final != nil) {
            if let f = view?.final {
                Text("\(metricName(f.metric)): base \(fmt(f.base)) → tuned \(fmt(f.tuned))").font(.title3)
                if f.kept == "tuned" {
                    Label("The tuned model is better by \(fmt(f.gain)). Keep it.", systemImage: "checkmark.seal.fill")
                        .foregroundStyle(theme.ok)
                    Button("Use in Chat") { Task { await useInChat(f.runId) } }
                        .buttonStyle(ZorpPrimaryButtonStyle())
                } else {
                    Label("Tuning did not beat the base model, so the base model is kept.", systemImage: "arrow.uturn.backward")
                        .foregroundStyle(.orange)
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
        VStack(alignment: .leading, spacing: 8) {
            Label(title, systemImage: done ? "checkmark.circle.fill" : "circle")
                .font(.zorp(14, weight: .semibold, relativeTo: .headline))
                .foregroundStyle(done ? theme.ok : theme.text)
            content()
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(16)
        .zorpCard()
    }

    /// The six steps as pills: done ones tinted, the next one filled.
    /// Display only; each step's own card holds its button.
    private var steps: [(title: String, done: Bool)] {
        [("Data", approved("data")),
         ("Plan", approved("plan")),
         ("Split", view?.split != nil),
         ("Base model", view?.baseline != nil),
         ("Train", session?.runId != nil && !(view?.trainingRunning ?? false)),
         ("Result", view?.final != nil)]
    }

    private var stepper: some View {
        let steps = self.steps
        let active = session == nil ? 0 : steps.firstIndex { !$0.done }
        return HStack(spacing: 6) {
            ForEach(Array(steps.enumerated()), id: \.offset) { index, step in
                let isActive = index == active
                Text("\(index + 1) · \(step.title)")
                    .font(.zorp(12, weight: isActive ? .semibold : .medium, relativeTo: .caption))
                    .foregroundStyle(isActive ? theme.onPrimary : step.done ? theme.primary : theme.muted)
                    .padding(.horizontal, 12)
                    .padding(.vertical, 5)
                    .background(Capsule().fill(isActive ? theme.primary
                                               : step.done ? theme.primary.opacity(0.18) : theme.surface))
                    .overlay(Capsule().strokeBorder(isActive || step.done ? .clear : theme.border))
                    .accessibilityLabel("Step \(index + 1), \(step.title), \(step.done ? "done" : isActive ? "current" : "not started")")
            }
        }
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
