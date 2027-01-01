//! zorp-agent: a research agent built on the tiny zorp core.
//! Milestone 1 (walking skeleton): normalized model turns + a bare agent loop.

pub mod active_skills;
mod agent;
pub mod agents;
mod approval;
pub mod assistant;
mod blocks;
mod capsule;
mod chat;
#[cfg(feature = "research")]
pub mod co_write;
#[cfg(feature = "code")]
pub mod code_tools;
pub mod compaction;
pub mod config;
mod context;
pub mod context_window;
#[cfg(feature = "research")]
pub mod critique;
mod deadline;
#[cfg(feature = "research")]
pub mod deliver;
pub mod doctor;
pub mod dream;
pub mod emoji;
pub mod emoji_table;
#[cfg(feature = "ensemble")]
pub mod ensemble;
mod flavor;
mod identity;
pub mod image_input;
mod instructions;
#[cfg(feature = "research")]
pub mod investigate;
pub mod line_editor;
#[cfg(feature = "memory")]
pub mod memory;
mod model;
pub mod panel;
mod policy;
mod provider;
mod reasoning;
#[cfg(feature = "recall")]
pub mod recall;
mod recorder;
mod render;
pub mod rl_dataset;
mod sandbox;
#[cfg(feature = "search")]
mod search_tool;
mod session;
pub mod sessions;
pub mod skill_routing;
mod skill_tool;
pub mod state;
pub mod streaming;
pub mod summary;
pub mod systemone;
pub mod title;
mod tools;
mod trust;
pub mod tryout;
#[cfg(feature = "research")]
pub mod validate;
mod verify;

pub use active_skills::{active_skills, ActiveSkill, Presence};
pub use agent::{
    web_search_availability, Agent, Outcome, RunRecorder, SteerInbox, Summarizer, ToolAvailability,
    SEARCH_PROVIDER_VAR,
};
pub use approval::{ApprovalMode, Approver, TerminalApprover};
pub use capsule::{
    default_user_capsules_dir, extract_fenced_block, is_reserved, project_capsules_dir, Capsule,
    CapsuleRegistry, CapsuleState,
};
pub use chat::{
    called_skill, chosen_skill_note, parse_command, ChatCommand, ReasoningCommand,
    COMMANDS as CHAT_COMMANDS,
};
pub use context::seed as seed_context;
pub use context_window::{
    compact_tool_results, estimate_tokens, parse_token_usage, plan_seed, CompactionOutcome,
    ContextBudget, ContextUsage, SeedPlan, TokenUsage, UsageSource,
};
pub use skill_routing::{
    parse_size_billions, skill_offer, ModelFacts, SkillOffer, SkillTier, TierChoice,
};
// `resolve_configured` and `resolve_scoped` are re-exported and nothing names
// them. Dropping them from this list is not the fix: `flavor` is a private
// module and both are one-line wrappers their own tests are the only caller
// of, so un-exporting them turns them into dead code and the clippy gate goes
// red. Either they keep earning a place in the public API or they get deleted
// along with the tests that hold them up.
pub use flavor::{
    content_hash, is_valid_flavor_name, named_flavor_exists, project_raw, resolve,
    resolve_configured, resolve_scoped, resolve_scoped_configured, ApprovalSection,
    ConfiguredFlavor, Flavor, Scope, ToolsSection, VerifySection,
};
pub use identity::DEFAULT_SYSTEM_PROMPT;
pub use instructions::load as load_instructions;
// `parse_assistant` sits in the same trap as the two flavor functions above:
// a one-line wrapper over `parse_assistant_completion`, in a private module,
// with tests as its only caller.
pub use model::{
    messages_to_body, parse_assistant, parse_assistant_completion, AssistantMessage,
    ConfiguredHttpModel, ContentPart, HttpModel, Message, MessageMetadata, MessageRecord, Model,
    ModelCompletion, ToolCall,
};
pub use panel::{
    default_lenses, report_lines, reviewer_tools, Agreement, Lens, PanelConfig, PanelFinding,
    PanelObserver, PanelReport, ReviewerFailure, ReviewerVerdict, SilentObserver, Target,
};
pub use policy::{Decision, Policy, Preset};
pub use provider::Provider;
pub use reasoning::{
    parse_env_reasoning_mode, CompletionOptions, CompletionTelemetry, ReasoningMode,
};
pub use recorder::SqliteRecorder;
pub use render::{
    chat_spinner_renderer, parse_spinner_verbs, render_assistant_text, stderr_renderer,
    LineRenderer, Renderer,
};
pub use sandbox::{cancel_token, srt, CancelToken, CommandOutput, Sandbox, SandboxMode, SrtStatus};
pub use session::{
    new_session_id, render_change_summary, suggestion_key, Compaction, ProjectRow, SessionRow,
    SetAgent, SetProject, Store, SuggestionDraft, SuggestionRow, WorkLogCounts, WorkLogEntry,
    WorkLogRow, WorkLogToolCall, MAX_PROJECT_NAME, SUGGESTION_STATES,
};
pub use tools::fs::{ListFiles, ReadFile, WriteFile};
pub use tools::git::{GitDiff, GitStatus};
pub use tools::patch::ApplyPatch;
pub use tools::search::SearchText;
pub use tools::shell::RunCommand;
pub use tools::{
    builtin_tools, builtin_tools_filtered, cap_output, summary_from_content, Context, FileChange,
    Registry, Tool, ToolError, ToolOutput, ToolResult,
};
pub use trust::TrustStore;
#[cfg(feature = "research")]
pub use validate::{parse_validation_result, ParseError, ValidateError, ValidationResult};
pub use verify::{Verifier, VerifyReport, VerifyResult};
pub use zorp::join_url;

#[cfg(feature = "mcp")]
pub mod mcp_adapter;
#[cfg(feature = "mcp")]
pub use mcp_adapter::McpToolAdapter;

/// Shared boxed error, mirroring the core so `?` composes across both crates.
pub type BoxErr = Box<dyn std::error::Error + Send + Sync>;
