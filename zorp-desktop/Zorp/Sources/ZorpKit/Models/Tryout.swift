import Foundation

/// `GET /api/tryout`: "Test this model" (ADR 0168). Mirrors
/// `zorp-web/src/tryout.rs` and `web/src/api.ts`.
///
/// The tasks, the grading and the block a person copies are
/// `zorp-agent tryout`, run by the server. Nothing here grades or rewords:
/// `text` is copied as it came, and the helpers below only lay out fields
/// the report already has, the way `web/src/tryout.ts` does.
public struct TryoutStatus: Decodable, Equatable, Sendable {
    /// False when the server cannot find the `zorp-agent` program.
    public let available: Bool
    public let unavailableReason: String?
    public let configured: Bool
    public let model: String
    public let catalogue: [String]
    public let quick: [String]
    public let timeoutSecs: Int
    public let maxSteps: Int
    public let sandbox: String
    public let running: Bool
    public let run: TryoutRun?

    enum CodingKeys: String, CodingKey {
        case available, configured, model, catalogue, quick, sandbox, running, run
        case unavailableReason = "unavailable_reason"
        case timeoutSecs = "timeout_secs"
        case maxSteps = "max_steps"
    }

    /// What starting costs, said before the button is pressed.
    public func estimate(full: Bool) -> String {
        let count = full ? catalogue.count : quick.count
        let minutes = Int((Double(count * timeoutSecs) / 60).rounded(.up))
        return "Tests the saved model, \(model). "
            + "Runs \(count) of \(catalogue.count) small agent tasks, one at a time. "
            + "Each task is stopped after \(timeoutSecs) seconds, so this takes at most "
            + "\(minutes) minutes. The model is busy until it ends. "
            + "Commands the model writes run on this Mac without asking (sandbox: \(sandbox)), "
            + "and a check on each command's text keeps the shell to the task's own directory."
    }

    /// One line saying where things stand.
    public var statusLine: String {
        if !available { return unavailableReason ?? "The test cannot run here." }
        if !configured { return "Connect a model first, then test it." }
        guard let run else { return "" }
        if run.running {
            if let current = run.current {
                return "Running task \(run.runs.count + 1) of \(run.tasks.count): \(current)."
            }
            return "Running. \(run.runs.count) of \(run.tasks.count) tasks finished."
        }
        return "\(run.cancelled ? "Cancelled" : "Finished"). Passed \(run.passRate)."
    }
}

/// A run in progress, or the last one finished.
public struct TryoutRun: Decodable, Equatable, Sendable {
    public let running: Bool
    /// The tasks asked for, in order. A cancelled run reaches fewer.
    public let tasks: [String]
    public let full: Bool
    public let timeoutSecs: Int
    public let current: String?
    public let cancelled: Bool
    public let runs: [TryoutResult]
    public let report: TryoutReport?
    /// The block exactly as the CLI prints it.
    public let text: String?

    enum CodingKeys: String, CodingKey {
        case running, tasks, full, current, cancelled, runs, report, text
        case timeoutSecs = "timeout_secs"
    }

    /// One row per task asked for. The report lists only the tasks a run
    /// reached, so the rest are waiting while it runs and not run once it
    /// has stopped. Never a fail.
    public var rows: [TryoutRow] {
        tasks.map { task in
            if let result = runs.first(where: { $0.task == task }) {
                let parts = [
                    result.steps.map { "\($0) steps" } ?? "",
                    String(format: "%.1fs", result.wallSecs),
                    result.reason,
                ]
                let state: TryoutRow.State = switch result.status {
                case .pass: .pass
                case .fail: .fail
                case .notRun: .notRun
                }
                return TryoutRow(task: task, state: state, detail: parts.filter { !$0.isEmpty }.joined(separator: ", "))
            }
            if running {
                return TryoutRow(task: task, state: current == task ? .running : .waiting, detail: "")
            }
            return TryoutRow(task: task, state: .notRun, detail: "not reached")
        }
    }

    /// The rate over attempted tasks only. Nothing attempted is n/a, not 0%.
    public var passRate: String {
        let attempted = report?.summary.attempted ?? 0
        let passed = report?.summary.passed ?? 0
        let rate = attempted == 0
            ? "n/a (0 attempted)"
            : "\(passed) of \(attempted) attempted (\(Int((100 * Double(passed) / Double(attempted)).rounded()))%)"
        return "\(rate), \(tasks.count - attempted) not run"
    }

    public var speed: String {
        guard let rate = report?.summary.outputTokensPerSec else {
            return "n/a (the provider reported no usage)"
        }
        return String(format: "%.1f output tokens/sec", rate)
    }

    /// How many tasks ran out of how many exist, so a quick run is not read
    /// as a full one.
    public func scope(catalogue: Int) -> String {
        let scope = full
            ? "Full test: all \(tasks.count) tasks"
            : "Quick test: \(tasks.count) of \(catalogue) tasks"
        return cancelled ? "\(scope). Cancelled before it finished." : scope
    }
}

public struct TryoutRow: Equatable, Identifiable, Sendable {
    public enum State: String, Sendable {
        case pass, fail, running, waiting
        case notRun = "not run"
    }

    public let task: String
    public let state: State
    public let detail: String
    public var id: String { task }
}

public struct TryoutResult: Decodable, Equatable, Sendable {
    public enum Status: String, Decodable, Sendable {
        case pass, fail
        case notRun = "not_run"
    }

    public let task: String
    public let status: Status
    /// From a fixed list chosen in code. Empty for a pass.
    public let reason: String
    public let steps: Int?
    public let wallSecs: Double

    enum CodingKeys: String, CodingKey {
        case task, status, reason, steps
        case wallSecs = "wall_secs"
    }
}

/// The report `zorp-agent tryout` writes as JSON, passed through untouched.
public struct TryoutReport: Decodable, Equatable, Sendable {
    public struct Hardware: Decodable, Equatable, Sendable {
        public let cpu: String
        public let ramGb: Int?
        public let os: String

        enum CodingKeys: String, CodingKey {
            case cpu, os
            case ramGb = "ram_gb"
        }

        public var line: String {
            "\(cpu), \(ramGb.map { "\($0) GB RAM" } ?? "RAM unknown"), \(os)"
        }
    }

    public struct Summary: Decodable, Equatable, Sendable {
        public let passed: Int
        public let attempted: Int
        public let notRun: Int
        public let outputTokensPerSec: Double?

        enum CodingKeys: String, CodingKey {
            case passed, attempted
            case notRun = "not_run"
            case outputTokensPerSec = "output_tokens_per_sec"
        }
    }

    public let model: String
    /// A description such as "ollama, loopback". Never a URL.
    public let endpoint: String
    public let hardware: Hardware
    public let summary: Summary
}
