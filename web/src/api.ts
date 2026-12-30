/**
 * Typed client for the zorp-web HTTP API.
 *
 * The base URL comes from `window.ZORP_API_BASE`. When it is empty the UI
 * talks to its own origin. Setting it lets these static files be served by a
 * CDN or a second container while the server runs somewhere else, which is the
 * whole reason the server and the UI are separate artifacts.
 */

// The one thing this module imports, and only because the fallback it names
// is a rule about the artifact pane rather than about HTTP. `artifact-view`
// imports nothing, so this cannot become a cycle.
import { textUrl } from "./artifact-view.ts";
import type { UploadFile } from "./attachments.ts";
import {
  readVoiceWaitStream,
  voiceWaitRequest,
  type VoiceWaitEvent,
} from "./voice-readiness.ts";

export type { VoiceWaitEvent } from "./voice-readiness.ts";

declare global {
  interface Window {
    /** Origin of the zorp-web server, for example "http://127.0.0.1:7777". */
    ZORP_API_BASE?: string;
    /** Shared secret, required by the server when it binds a non-loopback interface. */
    ZORP_API_TOKEN?: string;
  }
}

/**
 * One row in the session sidebar.
 *
 * `title` is the short name a model wrote for the conversation when there
 * is one, and the verbatim first message when there is not. The server
 * decides which; the browser never sees the difference and never needs to.
 * Either way it is text nobody here wrote, so it reaches the page through
 * `textContent`.
 */
export interface SessionSummary {
  id: string;
  title: string;
  updated_at: string;
  /**
   * The project this conversation is filed under, or `null` for none.
   *
   * A label and nothing else: the transcript, the title, the branch and
   * delete behaviour are all unchanged by it. The name behind the id comes
   * from `listProjects`, and like every other name in the sidebar it is
   * text a person typed and reaches the page through `textContent`.
   */
  project_id?: string | null;
  /** The agent profile this conversation runs under, or `null` for default. */
  agent?: string | null;
  /**
   * When the server last wrote this conversation, in epoch milliseconds.
   *
   * Absent for a conversation that exists only in the server's memory and
   * has no stored row yet. That absence is the signal: there is nothing to
   * label, so the row offers no move items.
   */
  updated?: number;
}

/** One project, as the server lists them: oldest first. */
export interface ProjectSummary {
  id: string;
  /** Typed by a person. It goes on the page through `textContent`. */
  name: string;
  /** Epoch milliseconds. */
  created: number;
}

/** One persisted turn in a session transcript. */
export type Message =
  | {
      role: "user" | "assistant";
      content: string;
      /** The files a user message carried. A name is untrusted text. */
      attachments?: { name: string; path: string }[];
    }
  /**
   * A stored tool call, drawn as an activity line exactly as the live `tool`
   * event is. `name` is the form the live event carries, `run_command(ls)`,
   * `summary` is the status derived from the stored result and may be empty,
   * and `phrase` is the model's own description of the call, model-authored
   * and display only.
   */
  | { role: "tool"; name: string; summary: string; phrase?: string };

/**
 * One recorded compaction, for a reopened transcript.
 *
 * Alongside the messages and never among them: a summary is not something
 * anybody said. The browser draws a marker after the message whose seq
 * matches `boundary_seq`, so a reopened conversation looks the way it did
 * live. Every message is still in `messages`; compaction changes what is
 * sent to a model and never what is on disk.
 */
export interface CompactionRecord {
  id: number;
  boundary_seq: number;
  /**
   * How many transcript entries this marker follows.
   *
   * Worked out on the server, because a boundary is a stored `messages.seq`
   * and this transcript drops the system and tool rows, so a position in it
   * is not one. The seqs live on that side and never come over the wire.
   */
  after: number;
  /** How many stored messages the summary stands for. */
  messages: number;
  /** Model-authored. Drawn as plain text, labelled as model-written. */
  summary: string;
  tokens_before: number;
  tokens_after: number;
  created: number;
  manual: boolean;
}

export interface SessionTranscript {
  messages: Message[];
  compactions: CompactionRecord[];
  agent?: string | null;
  /** The saved connection this conversation runs on, null for the main model. */
  connection?: string | null;
  /** The model picked on that connection, null for the connection's own. */
  connection_model?: string | null;
}

/**
 * Where an effective settings field's value came from: chosen in the
 * settings panel, read from the matching `ZORP_*` env var, or the
 * hardcoded fallback nobody asked for. Lets the panel say "from ZORP_MODEL"
 * instead of implying the user picked it.
 */
export type SettingsSource = "ui" | "env" | "default";

/**
 * Which wire protocol the configured endpoint speaks. Ollama is not a third
 * value here: it is "openai" pointed at a local base URL, offered in the
 * settings panel as a preset rather than a distinct provider.
 */
export type ModelProvider = "openai" | "anthropic";

/**
 * The effective model configuration, as `GET`/`PUT /api/settings` answer.
 * Settings live server-side; this is a read of what the server currently has,
 * not something the browser ships with every turn. There is no `api_key`
 * field here on purpose: the server never sends the key back out, only
 * `has_api_key`.
 */
export interface Settings {
  provider: ModelProvider;
  provider_source: SettingsSource;
  base_url: string;
  base_url_source: SettingsSource;
  model: string;
  model_source: SettingsSource;
  max_tokens: number | null;
  max_tokens_source: SettingsSource;
  has_api_key: boolean;
  api_key_source: SettingsSource;
  /** The text-to-speech model and voice, with where each came from. */
  speech_model: string;
  speech_model_source: SettingsSource;
  speech_voice: string;
  speech_voice_source: SettingsSource;
  /**
   * The OS-level sandbox the agent's shell commands run under: one of `off`,
   * `workspace`, `build` or `read-only`. `sandbox_source` says where it came
   * from; a mode set through `ZORP_SANDBOX` reports `env`, and the picker
   * then shows that the browser cannot override it.
   */
  sandbox: string;
  sandbox_source: SettingsSource;
  /**
   * False only when nothing at all is configured anywhere: no setting saved
   * through this panel, no `ZORP_*` env var, and no API key. That is exactly
   * the shape that used to fail silently on the first message, so the
   * composer checks this before letting anyone type.
   */
  configured: boolean;
  /**
   * The model speed dial: up to nine numbered slots, each a model parked for
   * a one-chord switch. Absent from a server built before the dial existed.
   * A slot never carries an API key; the one key in `ZORP_API_KEY` is used
   * as it is for the model form.
   */
  dial?: DialSlot[];
  /** Saved model connections. Absent from a server that predates them. */
  connections?: ModelConnection[];
  /** The connection a new conversation starts on, or null for the main model. */
  default_connection?: string | null;
}

/**
 * A saved model connection: an endpoint kept beside the main model so a
 * conversation can run on it. **No key:** `has_api_key` says whether the
 * server holds one, and a key is sent only in `connection_keys`.
 */
export interface ModelConnection {
  id: string;
  label?: string | null;
  provider?: string | null;
  base_url: string;
  model?: string | null;
  max_tokens?: number | null;
  api_key_env?: string | null;
  has_api_key?: boolean;
}

/**
 * One speed-dial slot. Exactly the non-secret fields a settings save carries,
 * plus a number and an optional label. **No API key:** the type has no field
 * for one, so a slot cannot hold a secret.
 */
export interface DialSlot {
  slot: number;
  label?: string;
  provider?: string;
  base_url?: string;
  model?: string;
  max_tokens?: number;
}

/**
 * Body of `PUT /api/settings`. Every field is optional: a PUT only changes
 * what it names, leaving the rest of the stored settings alone. `api_key` is
 * sent once and never read back; an empty string clears the stored key.
 */
export interface SettingsUpdate {
  provider?: string;
  base_url?: string;
  model?: string;
  max_tokens?: number;
  api_key?: string;
  /** TTS model/voice names, or empty strings to clear them to the default. */
  speech_model?: string;
  speech_voice?: string;
  /** A sandbox mode name, or the empty string to clear it back to `off`. */
  sandbox?: string;
  /**
   * The whole speed dial, sent only when the settings pane saves the slots.
   * A chord press is an ordinary save of one slot's model fields and does
   * not send this. An empty array clears the dial. A slot never carries a
   * key.
   */
  dial?: DialSlot[];
  /** The whole connection list, sent only when the connections section saves. */
  connections?: ModelConnection[];
  /** A connection id, or the empty string for the main model. */
  default_connection?: string;
  /** Keys typed in this save, by connection id. Never read back. */
  connection_keys?: Record<string, string>;
}

/**
 * What `GET /api/settings/models` answers with. This endpoint is always 200:
 * an unreachable or non-JSON endpoint comes back as an empty list with
 * `error` explaining why, never a thrown request failure, so the panel can
 * fall back to the free-text model field instead of looking broken.
 */
export interface ModelsList {
  models: string[];
  /**
   * The same models, in the same order, with whatever else the endpoint
   * said about each. Empty on an older server, which is why `models` is
   * still the list every existing caller reads.
   */
  details: ModelDetail[];
  error: string | null;
}

/**
 * One model as the endpoint described it.
 *
 * Everything past `id` is optional because only some providers say it, and
 * a missing price is not a price of zero. A provider that states nothing
 * has not said a model is free, and the first-run flow keeps those apart
 * rather than sorting an unpriced listing into free and paid.
 *
 * Prices are per token, as the provider stated them. OpenRouter states a
 * negative price for a model whose cost is decided per request, so a
 * negative number is not a price either.
 *
 * `id` and `name` are remote text. They reach the page through
 * `textContent` and nothing else.
 */
export interface ModelDetail {
  id: string;
  name?: string;
  context_length?: number;
  prompt_price?: number;
  completion_price?: number;
  /**
   * What the model answers with, when the listing says. OpenRouter serves
   * image and audio models beside the chat ones and separates them only
   * here. Absent is a provider that said nothing, which is not the same as
   * one that said "not text".
   */
  output_modalities?: string[];
}

/** What `POST /api/settings/test` answers with. */
export interface ConnectionTestResult {
  ok: boolean;
  reason?: string;
}

/**
 * Whether one tool is there, and when it is not, why not.
 *
 * `detail` is written for a person: it names the missing feature or the
 * missing environment variable rather than a code.
 */
export interface ToolAvailability {
  available: boolean;
  detail: string;
}

/** What `GET /api/capabilities` answers with. */
export interface Capabilities {
  web_search: ToolAvailability;
  voice: VoiceStatus;
  /** Absent from a server built before skills were reported. */
  skills?: SkillAvailability;
  /** Whether this build has RL Studio (the `train` feature). */
  rl_studio?: { available: boolean };
  /** Absent from a server built before speech was reported. */
  speech?: SpeechStatus;
  /** Absent from a server built before the sandbox was reported. */
  sandbox?: SandboxCapability;
  /** Code Intelligence (the `code` feature), with the server's reason when off. */
  code?: { available: boolean; reason: string | null };
}

/**
 * What `GET /api/speech/status` answers with, and the `speech` field of
 * capabilities. `available` is whether the build has the feature;
 * `runtime_reachable` and `model_present` are whether a local Ollama speech
 * runtime and the model are actually there. Speech can be used only when all
 * three hold.
 */
export interface SpeechStatus {
  available: boolean;
  runtime_reachable: boolean;
  model_present: boolean;
  endpoint: string | null;
  model: string | null;
  voice: string | null;
  voices: string[];
  detail: string;
}

/**
 * The effective sandbox mode and whether it could actually run. `available`
 * is observed by running `srt`, so a mode the page would show as active but
 * a command would refuse reports `false` with the reason in `detail`.
 */
export interface SandboxCapability {
  mode: string;
  available: boolean;
  detail: string;
}

/**
 * How many skills this server can see.
 *
 * A count and not a list, so a capabilities call does not carry every
 * description on the machine. The page draws a pill from it and asks
 * `/api/skills` when somebody opens the pill.
 */
export interface SkillAvailability {
  available: boolean;
  count: number;
}

/**
 * One installed skill, as `GET /api/skills` lists it.
 *
 * Name, description and where it came from. **Never the body.** A skill
 * body is untrusted text that the agent hands to a model as a tool result;
 * it has no business on a page, and the listing route does not send it.
 *
 * `declared_tools` is what the skill's frontmatter asked for. It is
 * reported and never acted on, so the gap between what a skill wants and
 * what it gets is visible rather than silent. Every string here reaches the
 * page through `textContent`: a `SKILL.md` is a file zorp did not write.
 */
export interface SkillSummary {
  name: string;
  description: string;
  path: string;
  scope: "user" | "workspace" | "env" | "other";
  declared_tools: string[];
}

export interface SkillListing {
  skills: SkillSummary[];
  /** A skill that could not be read or parsed, named rather than swallowed. */
  warnings: string[];
  /** Absent from a server built before skills were routed by model. */
  offer?: SkillOffer | null;
}

/**
 * Which installed skills a model is offered, and the rule that decided.
 *
 * The component skill is left out of a small model's `skill` index, by a
 * rule in code over the model id and its context window, never by a model
 * call. The listing still shows every skill on disk, so this is what says
 * why one of them is missing from a conversation. `reason` is the rule's
 * own sentence; `setting` is what `ZORP_SKILL_TIER` asked for. The model id
 * came off a settings file or a provider's listing, and like every other
 * string here it reaches the page through `textContent`.
 */
export interface SkillOffer {
  /** Null when no model is configured yet. */
  model: string | null;
  tier: "full" | "plain";
  setting: "auto" | "full" | "plain";
  reason: string;
  /** Installed skills this model is not offered, by name. */
  withheld: string[];
}

/** A well formed offer, or null. An older server sends none. */
function offerFrom(raw: unknown): SkillOffer | null {
  const o = raw as Partial<SkillOffer> | null | undefined;
  if (!o || typeof o.reason !== "string" || (o.tier !== "full" && o.tier !== "plain")) {
    return null;
  }
  return {
    model: typeof o.model === "string" ? o.model : null,
    tier: o.tier,
    setting: o.setting === "full" || o.setting === "plain" ? o.setting : "auto",
    reason: o.reason,
    withheld: Array.isArray(o.withheld)
      ? o.withheld.filter((n): n is string => typeof n === "string")
      : [],
  };
}

/** Every skill this server can see. Read-only: there is no route that loads one. */
export async function fetchSkills(): Promise<SkillListing> {
  const body = await request<SkillListing>("GET", "/api/skills");
  return {
    skills: Array.isArray(body?.skills) ? body.skills : [],
    warnings: Array.isArray(body?.warnings) ? body.warnings : [],
    offer: offerFrom(body?.offer),
  };
}

/** A custom emoji a person added: its name and the content type served. */
export interface CustomEmoji {
  name: string;
  type: string;
}

/** The custom emoji the server has, for the renderer and the picker. */
export async function fetchEmoji(): Promise<CustomEmoji[]> {
  const body = await request<{ emoji?: CustomEmoji[] }>("GET", "/api/emoji");
  return Array.isArray(body?.emoji) ? body.emoji : [];
}

/**
 * Add a custom emoji: the raw file as the body, the name in the query. Not the
 * JSON `request` helper, because the body is binary; the type is sniffed on
 * the server, not declared here.
 */
export async function addEmoji(name: string, file: Blob): Promise<void> {
  let response: Response;
  try {
    response = await fetch(url(`/api/emoji?name=${encodeURIComponent(name)}`), {
      method: "POST",
      headers: authHeaders(),
      body: file,
    });
  } catch {
    throw new ApiError(0, "cannot reach the zorp server");
  }
  if (!response.ok) {
    const detail = (await response.text().catch(() => "")).trim();
    throw new ApiError(response.status, detail || `adding :${name}: failed with ${response.status}`);
  }
}

/** Remove a custom emoji by name. */
export async function deleteEmoji(name: string): Promise<void> {
  await request<void>("DELETE", `/api/emoji/${encodeURIComponent(name)}`);
}

/**
 * What became of one skill's instructions in a conversation's context.
 *
 * The distinction that matters is `present` against the rest. A skill body
 * is a tool result body, and compaction elides and drops those oldest
 * first, so a skill loaded twenty turns ago may have left the request long
 * ago while the activity line still shows the call that loaded it.
 *
 * - `present`: the instructions are in the request being sent.
 * - `elided`: the call is there, the body was replaced by a marker.
 * - `dropped`: the call is not in the request at all.
 * - `unrecorded`: the result was never written, so a synthetic one stands in.
 */
export type SkillPresence = "present" | "elided" | "dropped" | "unrecorded";

/**
 * One skill that was loaded in this conversation, and where it stands now.
 *
 * `name` is read out of the header zorp writes onto a loaded body, so it is
 * the registry's name for the skill and never a string the model chose. It
 * still reaches the page through `textContent`, like every other name here.
 *
 * `scope` is null when the skill is no longer installed. That row is kept
 * rather than dropped, because instructions from a file that is no longer
 * on disk are exactly what this listing is for.
 */
export interface ActiveSkill {
  name: string;
  scope: SkillSummary["scope"] | null;
  presence: SkillPresence;
  active: boolean;
  /** The sequence number of the call that loaded it. */
  seq: number;
  /** How many times this skill was loaded in the conversation. */
  loads: number;
  /** Bytes this body occupies in the request. Zero unless present. */
  bytes_in_window: number;
}

export interface ActiveSkillListing {
  skills: ActiveSkill[];
  /** How many skills were loaded at any point. */
  loaded: number;
  /** How many still have their instructions in the request. */
  active: number;
  /**
   * What this conversation's model is offered, with its agent applied.
   * Absent from a server built before skills were routed by model.
   */
  offer?: SkillOffer | null;
}

/**
 * Which skills are in one conversation's context.
 *
 * Read-only, like `fetchSkills`. There is no route that loads a skill and
 * this is not one: loading is the agent's `skill` tool.
 */
export async function fetchActiveSkills(sessionId: string): Promise<ActiveSkillListing> {
  const body = await request<ActiveSkillListing>(
    "GET",
    `/api/sessions/${encodeURIComponent(sessionId)}/skills/active`,
  );
  return {
    skills: Array.isArray(body?.skills) ? body.skills : [],
    loaded: typeof body?.loaded === "number" ? body.loaded : 0,
    active: typeof body?.active === "number" ? body.active : 0,
    offer: offerFrom(body?.offer),
  };
}

/** The server's observed local voice runtime state. */
export interface VoiceStatus {
  available: boolean;
  runtime_reachable: boolean;
  model_present: boolean;
  setup_available: boolean;
  endpoint: string | null;
  model: string | null;
  stage: VoiceWaitEvent["stage"] | null;
  detail: string;
}

/** Qwen3-ASR's editable text and detected language. */
export interface VoiceTranscription {
  text: string;
  language: string;
}

/** The agent started work. Drives the in-progress indicator. */
export interface WorkingEvent {
  seq: number;
  type: "working";
}

/** The agent stopped working. Pairs with `working`. */
export interface WorkingDoneEvent {
  seq: number;
  type: "working_done";
}

/** A tool ran. Rendered as the CLI's compact activity line. */
export interface ToolEvent {
  seq: number;
  type: "tool";
  name: string;
  summary: string;
  /** The model's own description of the call, when it gave one; model-authored, display only. */
  phrase?: string;
}

/**
 * A tool call is about to run. Sent after approval, where the policy asked
 * for one, and before the tool executes. The `tool` event for the same call
 * follows with its result and carries the same `name` and `phrase`.
 */
export interface ToolStartedEvent {
  seq: number;
  type: "tool_started";
  name: string;
  /** The model's own description of the call, when it gave one; model-authored, display only. */
  phrase?: string;
}

/** A verification command ran and either passed or failed. */
export interface VerifyEvent {
  seq: number;
  type: "verify";
  command: string;
  passed: boolean;
}

/** Out of band commentary from the harness, not from the model. */
export interface NoticeEvent {
  seq: number;
  type: "notice";
  text: string;
}

/**
 * A fragment of the answer, as the model produces it.
 *
 * A preview. The `AssistantEvent` below is the server's one authoritative
 * statement of what the model said, and it replaces whatever these built.
 */
export interface AssistantDeltaEvent {
  seq: number;
  type: "assistant_delta";
  text: string;
}

/**
 * The fragments streamed so far are withdrawn.
 *
 * The provider dropped the answer after `events` payloads had reached the
 * page, and the agent is asking again, re-ask `reask` of `bound`. The
 * fragments come down and the fresh answer streams into their place;
 * without this the start of the new answer would land on the end of the
 * dead one.
 */
/**
 * A message the person sent into the running turn has joined the transcript,
 * here in the stream. Until this arrives the message is only waiting: a turn
 * on its last model call never takes it.
 */
export interface SteeredEvent {
  seq: number;
  type: "steered";
  text: string;
}

export interface AssistantWithdrawnEvent {
  seq: number;
  type: "assistant_withdrawn";
  events: number;
  reask: number;
  bound: number;
}

/** Model output meant for the reader. */
export interface AssistantEvent {
  seq: number;
  type: "assistant";
  text: string;
}

/**
 * The agent is parked on a tool that needs a human decision. Nothing runs
 * until `approve` resolves it, and the server denies it on timeout.
 */
export interface ApprovalRequestEvent {
  seq: number;
  type: "approval_request";
  id: string;
  tool: string;
  arguments: string;
}

/** Where a context token count came from. */
export type ContextUsageSource = "reported" | "estimated";

/**
 * How full the model's context window is.
 *
 * `source` is not decoration. `reported` is what the provider said the last
 * request actually cost. `estimated` is zorp dividing byte lengths by four
 * because the provider said nothing. Showing them the same way would claim a
 * precision one of them does not have, so the meter marks the estimate.
 *
 * `limit_tokens` is absent when nobody has told zorp how large the window is,
 * which is the default: it talks to arbitrary OpenAI-compatible and Anthropic
 * endpoints, local Ollama included, and none of them can be asked. There is
 * then no denominator and the meter says so rather than inventing one.
 */
export interface ContextEvent {
  seq: number;
  type: "context";
  used_tokens: number;
  limit_tokens?: number;
  source: ContextUsageSource;
}

/**
 * zorp is writing a summary of the older conversation, right now.
 *
 * A model call the person did not ask for, sitting between their message
 * and their answer, so the composer says what is happening and holds the
 * send button until `compacted`. `manual` is true when they asked for it
 * with `/compact`.
 */
export interface CompactingEvent {
  seq: number;
  type: "compacting";
  messages: number;
  tokens_before: number;
  manual: boolean;
}

/**
 * The summary landed, or it did not.
 *
 * `summary` is **model-authored text**. It is drawn under a collapsed
 * marker, labelled as model-written, as plain text through `textContent`
 * and never through the markdown renderer: a summary drawn as headings and
 * lists starts to look like part of the conversation, and the whole point
 * of the marker is that it is not.
 *
 * `ok` false carries `reason` in the server's own words and the turn went
 * ahead anyway on the deterministic elision that has always been there. A
 * failed summary never blocks a turn.
 */
export interface CompactedEvent {
  seq: number;
  type: "compacted";
  ok: boolean;
  boundary_seq?: number;
  tokens_before: number;
  tokens_after: number;
  summary?: string;
  reason?: string;
  manual: boolean;
}

/**
 * This session now has a short, model-written name.
 *
 * Arrives after `done`, because the server asks for it once the turn has
 * an answer to read and never makes the turn wait. It arrives only when a
 * title was actually written: a call that failed, was refused, or was
 * declined sends nothing, and the row keeps showing the first message.
 *
 * `title` is model output. It goes on the page through `textContent`, the
 * same as every other line a model wrote.
 */
export interface SessionTitleEvent {
  seq: number;
  type: "session_title";
  title: string;
}

/** The turn failed. Always shown, never swallowed. */
export interface ErrorEvent {
  seq: number;
  type: "error";
  message: string;
}

/**
 * A human pressed stop and the run ended because of it.
 *
 * Not an `ErrorEvent`, because the reader is the one who caused it. `done`
 * still follows, the same as every other way a turn can end.
 */
export interface StoppedEvent {
  seq: number;
  type: "stopped";
}

/**
 * The turn finished. The session stays open for the next message, and so does
 * the stream. Closing the `EventSource` here would look tidy and would stop
 * the next turn from streaming at all.
 */
export interface DoneEvent {
  seq: number;
  type: "done";
}

/**
 * One message recalled out of an earlier conversation and quoted to the
 * model, with everything needed to say where it came from.
 *
 * `author` is "you" or "the assistant", spelled out by the server rather
 * than left as a role name. The difference between a thing the user wrote
 * and a thing a model wrote is the whole reason this is on the page: an
 * assistant line is a model's earlier output and not a checked fact.
 *
 * `text` is verbatim stored text, never a summary. Nothing in zorp asks a
 * model to write down what it learned from the corpus, so there is no
 * derived claim this could be carrying.
 */
export interface MemoryCitation {
  conversation_id: string;
  title: string;
  seq: number;
  author: string;
  /** `YYYY-MM-DD`, or empty when the store recorded no date. */
  when: string;
  text: string;
  /** Cosine similarity. Ranks this list and means nothing outside it. */
  score: number;
}

/**
 * What this turn recalled, sent before the model is called.
 *
 * Sent even when `used` is empty, because "memory was on and found
 * nothing" and "memory was off" look identical otherwise. `unavailable`
 * carries the reason a recall could not run, most often no local embedder;
 * the turn goes ahead without memory and this is the only thing that says
 * so.
 */
export interface MemoryEvent {
  seq: number;
  type: "memory";
  used: unknown;
  unavailable?: string | null;
}

/** How bad a reviewer thinks something is. */
export type Severity = "note" | "concern" | "blocking";

/** One thing one reviewer objected to. */
export interface PanelFinding {
  severity: Severity;
  claim: string;
  /**
   * Where in the material it applies. Free text, because a panel may be
   * reviewing a document, a diff or a record and a line number does not
   * fit all three. Corroboration is computed by matching these, server
   * side, so a reviewer that leaves it vague makes its own finding
   * harder to corroborate.
   */
  locus: string;
}

/** One locus and every lens that raised something about it. */
export interface Agreement {
  locus: string;
  /**
   * The lenses that raised it. Its length is the corroboration count,
   * and it counts lenses rather than findings so one reviewer listing
   * the same objection three times cannot corroborate itself.
   */
  lenses: string[];
  highest: Severity;
}

/**
 * One reviewer on a panel has started.
 *
 * A panel is several agents at once, so the page needs a per reviewer
 * signal rather than the single `working` a turn emits. Without it a
 * five reviewer panel shows one spinner and no sign that four already
 * finished.
 */
export interface ReviewerStartedEvent {
  seq: number;
  type: "reviewer_started";
  lens: string;
}

/** One reviewer came back with a readable verdict. */
export interface ReviewerFinishedEvent {
  seq: number;
  type: "reviewer_finished";
  lens: string;
  findings: PanelFinding[];
  /** The reviewer's whole answer, so a reader can see the reasoning. */
  answer: string;
}

/**
 * One reviewer did not come back with anything countable.
 *
 * Shown, never swallowed. A panel of five where two failed is not a
 * panel of three, and a page that only draws successes draws it as one.
 */
export interface ReviewerFailedEvent {
  seq: number;
  type: "reviewer_failed";
  lens: string;
  why: string;
}

/**
 * The panel finished.
 *
 * `complete` is the field that must reach the reader. Two of two
 * reviewers agreeing is a weaker claim than two of five, and the
 * corroboration count alone cannot tell them apart.
 */
export interface PanelDoneEvent {
  seq: number;
  type: "panel_done";
  target: string;
  lenses_requested: number;
  verdicts: number;
  complete: boolean;
  agreements: Agreement[];
}

/**
 * One Zorp mode attempt finished, meaning one `investigate` run.
 *
 * `approved` is whether the post-attempt checkpoint kept the track
 * alive. Absent means the attempt did not get that far, and an `error`
 * frame follows saying why. The frame is sent either way on purpose:
 * conditions are recorded before the work starts, so an attempt that
 * fell over still left something in the ledger.
 *
 * The ledger itself is not in here. It is read back through
 * `getLedger`, which the page can call again without running anything.
 */
export interface InvestigateDoneEvent {
  seq: number;
  type: "investigate_done";
  track_id: string;
  approved?: boolean;
  /**
   * The attempt did not start because nothing had committed a metric and
   * a kill threshold for this question: none was typed, none was on
   * record, and the model would not propose one it was confident enough
   * about. The page opens the form.
   *
   * A flag and not a sentence to match on. The escalation is the one
   * error the page acts on rather than only shows, so recognising it from
   * wording would fail by silently never opening the form.
   */
  needs_prereg?: boolean;
  /**
   * The write-up the attempts produced, as a workspace path the artifact
   * pane can open. Absent when the track was killed by its own threshold
   * (the breach is the answer, and no draft is written for one) or when
   * the writing stage could not finish.
   *
   * A path and not the prose. The pane serves and re-reads the file, so
   * sending the text here would put a second copy on the page that goes
   * stale as soon as `critique` revises it.
   */
  artifact?: string;
}

/**
 * A Zorp mode run reached a new stage.
 *
 * Sent as the run goes, so the page can draw a run in progress instead
 * of two minutes of nothing followed by a verdict. It carries no prose:
 * `phase` is one of a fixed set of names the server chooses and the
 * sentence a reader sees is this page's own. What the model says it is
 * doing already streams as `assistant` text underneath.
 *
 * `ledger` rides along on `attempt-finished` rather than being fetched,
 * and that is not an optimisation. `getLedger` opens the run record, a
 * running attempt is holding that lock, and asking for it mid-run would
 * deadlock; the server reads it on the thread that holds the lock and
 * sends the answer. `getLedger` is for a run that has finished, and it
 * answers 409 while one is going.
 */
export interface InvestigateProgressEvent {
  seq: number;
  type: "investigate_progress";
  track_id: string;
  phase: "prereg" | "attempt-started" | "attempt-finished" | "write-up" | "critique";
  attempt?: number;
  of?: number;
  ledger?: Ledger;
}

/**
 * A research checkpoint is waiting on a person.
 *
 * The track-granularity twin of `approval_request`, and a different
 * question with a different consequence. Declining a tool call means the
 * call does not run. Declining a checkpoint kills the track, which is why
 * this is its own frame, answered on its own route, and drawn as its own
 * card rather than reusing the approval one with a different label.
 *
 * `prompt` is composed by `zorp-track` out of the recorded metric, the
 * pre-registered threshold and the attempt's own summary, so it holds
 * model-authored text and goes on the page through `textContent`.
 */
export interface CheckpointRequestEvent {
  seq: number;
  type: "checkpoint_request";
  id: string;
  /**
   * `investigate-prereg` before the first attempt, `investigate` after
   * each one, and whatever `co_write` and `critique` name theirs. The
   * page says which, because declining the first kills a track that has
   * no evidence in it yet and declining the second kills one that does.
   */
  kind: string;
  prompt: string;
}

export type ZorpEvent =
  | WorkingEvent
  | WorkingDoneEvent
  | ToolStartedEvent
  | ToolEvent
  | VerifyEvent
  | NoticeEvent
  | AssistantDeltaEvent
  | AssistantWithdrawnEvent
  | SteeredEvent
  | AssistantEvent
  | ApprovalRequestEvent
  | ContextEvent
  | CompactingEvent
  | CompactedEvent
  | MemoryEvent
  | SessionTitleEvent
  | ErrorEvent
  | StoppedEvent
  | ReviewerStartedEvent
  | ReviewerFinishedEvent
  | ReviewerFailedEvent
  | PanelDoneEvent
  | InvestigateProgressEvent
  | CheckpointRequestEvent
  | InvestigateDoneEvent
  | DoneEvent;

export type ZorpEventType = ZorpEvent["type"];

/** Anything the server answered with that was not a success. */
export class ApiError extends Error {
  readonly status: number;

  constructor(status: number, message: string) {
    super(message);
    this.name = "ApiError";
    this.status = status;
  }
}

/**
 * A turn is already running on this session. The server rejects the second one
 * rather than queueing it, because interleaved turns would corrupt the
 * transcript.
 */
export class TurnBusyError extends ApiError {
  constructor(message: string) {
    super(409, message);
    this.name = "TurnBusyError";
  }
}

/**
 * What the server says when it has nowhere to work.
 *
 * Exact text, and the server sends exactly this. Starting a turn, a panel
 * or an investigate run all answer 409 with it, which is the same status a
 * busy session answers with, so the body is the only thing that tells the
 * two apart. The page needs them apart: one is "wait a moment" and the
 * other is "pick a directory".
 */
export const NO_WORKSPACE = "no workspace chosen";

/**
 * Name the 409 a start got.
 *
 * One function for all three starts, because a rule about which 409 means
 * what is a rule the panel and the investigate run share with turns, and
 * three copies of it is three chances for one to drift.
 */
function startFailure(error: unknown): unknown {
  if (error instanceof ApiError && error.status === 409 && error.message !== NO_WORKSPACE) {
    return new TurnBusyError("a turn is already running on this session");
  }
  return error;
}

/** Base URL with any trailing slashes removed, so path joins stay clean. */
export function apiBase(): string {
  const raw = typeof window === "undefined" ? "" : window.ZORP_API_BASE;
  return (raw ?? "").replace(/\/+$/, "");
}

function apiToken(): string {
  return (typeof window === "undefined" ? "" : window.ZORP_API_TOKEN) ?? "";
}

/**
 * Build a request URL. The token rides as a query parameter because
 * `EventSource` cannot set headers, and one mechanism that works everywhere
 * beats two that each work half the time. Fetches also send it as a bearer
 * header, which is what a server is most likely to check.
 */
function url(path: string): string {
  const full = apiBase() + path;
  const token = apiToken();
  if (!token) {
    return full;
  }
  const separator = full.includes("?") ? "&" : "?";
  return `${full}${separator}token=${encodeURIComponent(token)}`;
}

function segment(value: string): string {
  return encodeURIComponent(value);
}

async function request<T>(method: string, path: string, body?: unknown): Promise<T> {
  const headers: Record<string, string> = {};
  if (body !== undefined) {
    headers["content-type"] = "application/json";
  }
  const token = apiToken();
  if (token) {
    headers["authorization"] = `Bearer ${token}`;
  }

  let response: Response;
  try {
    response = await fetch(url(path), {
      method,
      headers,
      body: body === undefined ? undefined : JSON.stringify(body),
    });
  } catch (cause) {
    const where = apiBase() || "this page's origin";
    throw new ApiError(0, `cannot reach the zorp server at ${where}`);
  }

  if (!response.ok) {
    const detail = (await response.text().catch(() => "")).trim();
    throw new ApiError(response.status, detail || `${method} ${path} failed with ${response.status}`);
  }

  const text = await response.text();
  if (!text) {
    return undefined as T;
  }
  try {
    return JSON.parse(text) as T;
  } catch {
    throw new ApiError(response.status, `${method} ${path} returned a body that is not JSON`);
  }
}

/* ------------------------------------------------------------------ */
/* "Test this model": zorp-agent tryout from the page (ADR 0168)        */
/* ------------------------------------------------------------------ */

/** One task's outcome. `not_run` means nothing was measured, never a fail. */
export type TryoutTaskStatus = "pass" | "fail" | "not_run";

export interface TryoutRunResult {
  task: string;
  repetition: number;
  status: TryoutTaskStatus;
  /** From a fixed list chosen in code. Empty for a pass. */
  reason: string;
  steps: number | null;
  wall_secs: number;
  output_tokens: number | null;
  timed_ms: number;
}

/** The report `zorp-agent tryout` writes as JSON, passed through untouched. */
export interface TryoutReport {
  zorp_version: string;
  model: string;
  /** A description such as "ollama, loopback". Never a URL. */
  endpoint: string;
  hardware: { cpu: string; ram_gb: number | null; os: string };
  sandbox: string;
  max_steps: number;
  timeout_secs: number;
  repetitions: number;
  total_wall_secs: number;
  summary: {
    passed: number;
    attempted: number;
    not_run: number;
    output_tokens_per_sec: number | null;
    median_steps: number | null;
  };
  runs: TryoutRunResult[];
}

/** A run in progress, or the last one finished. */
export interface TryoutRun {
  running: boolean;
  /** The tasks asked for, in order. A cancelled run reaches fewer. */
  tasks: string[];
  full: boolean;
  timeout_secs: number;
  current: string | null;
  cancelled: boolean;
  runs: TryoutRunResult[];
  report: TryoutReport | null;
  /** The block exactly as the CLI prints it. */
  text: string | null;
}

export interface TryoutStatus {
  /** False when the server cannot find the `zorp-agent` program. */
  available: boolean;
  unavailable_reason: string | null;
  configured: boolean;
  model: string;
  catalogue: string[];
  quick: string[];
  timeout_secs: number;
  max_steps: number;
  sandbox: string;
  running: boolean;
  run: TryoutRun | null;
}

export async function fetchTryout(): Promise<TryoutStatus> {
  return request<TryoutStatus>("GET", "/api/tryout");
}

/** Start a run: the quick subset, or every task when `full`. 409 if one is running. */
export async function startTryout(full: boolean): Promise<void> {
  await request<unknown>("POST", "/api/tryout/start", { full });
}

export async function cancelTryout(): Promise<void> {
  await request<unknown>("POST", "/api/tryout/cancel");
}

/**
 * Call `onChange` whenever the server says a run moved. The frame is only a
 * nudge: the caller reads `GET /api/tryout`, which is the whole state, so a
 * missed frame costs nothing. Returns the function that stops watching.
 */
export function watchTryout(onChange: () => void): () => void {
  const source = new EventSource(url("/api/tryout/events"));
  // On open too: a run can move between the caller's last read and this
  // connection, and a frame sent before it existed is gone.
  source.onopen = onChange;
  source.onmessage = onChange;
  return () => source.close();
}

/** Start a session. Returns its id. */
/** Whether the configured base URL is actually a zorp server.
 *
 * Worth checking on load. When the UI is served as static files the base URL
 * defaults to the page's own origin, so a plain file server answers, the UI
 * looks connected, and the first message returns that server's HTML error
 * page. Better to say the server is missing before anyone types.
 */
export async function serverIsReachable(): Promise<boolean> {
  try {
    const response = await fetch(url("/api/health"));
    if (!response.ok) return false;
    const contentType = response.headers.get("content-type") ?? "";
    if (!contentType.includes("application/json")) return false;
    const body = (await response.json()) as { status?: string };
    return body.status === "ok";
  } catch {
    return false;
  }
}

export async function newSession(): Promise<string> {
  const created = await request<{ id: string }>("POST", "/api/sessions", {});
  return created.id;
}

/** List sessions, newest first as the server orders them. */
export async function listSessions(): Promise<SessionSummary[]> {
  const sessions = await request<SessionSummary[]>("GET", "/api/sessions");
  return Array.isArray(sessions) ? sessions : [];
}

/**
 * Every project, oldest first, so the sidebar keeps the order they were
 * made in.
 */
export async function listProjects(): Promise<ProjectSummary[]> {
  const body = await request<{ projects?: ProjectSummary[] }>("GET", "/api/projects");
  return Array.isArray(body?.projects) ? body.projects : [];
}

/**
 * Make a project. A 400 means the name did not survive being trimmed, or
 * was too long; the server's own message says which.
 */
export async function createProject(name: string): Promise<ProjectSummary> {
  return request<ProjectSummary>("POST", "/api/projects", { name });
}

/**
 * Remove a project. **This deletes no conversation.** Everything filed
 * under it is unfiled and stays where it was.
 */
export async function deleteProject(id: string): Promise<void> {
  await request<void>("DELETE", `/api/projects/${segment(id)}`);
}

/**
 * File a conversation under a project, or take it out of one with `null`.
 * A 409 means a turn is running on it; a 404 means the server has no such
 * session or no such project.
 */
export async function setSessionProject(id: string, projectId: string | null): Promise<void> {
  await request<void>("PUT", `/api/sessions/${segment(id)}/project`, { project_id: projectId });
}

/** Replay a stored conversation. */
export async function getSession(id: string): Promise<SessionTranscript> {
  const transcript = await request<SessionTranscript>("GET", `/api/sessions/${segment(id)}`);
  return {
    messages: Array.isArray(transcript?.messages) ? transcript.messages : [],
    // An older server sends no compactions, and a transcript with no
    // markers is what this page drew before they existed.
    compactions: Array.isArray(transcript?.compactions) ? transcript.compactions : [],
  };
}

/** What `POST /api/sessions/:id/compact` answers. */
export interface CompactResult {
  compacted: boolean;
  reason?: string;
  boundary_seq?: number;
  tokens_before?: number;
  tokens_after?: number;
}

/**
 * Summarize the older part of this conversation now, because the person
 * typed `/compact`.
 *
 * The window does not have to be known: a person asking is its own
 * trigger. A 409 means a turn is running on it. A conversation too short
 * to compact is a 200 with `compacted: false` and the reason, which is a
 * command that declined rather than one that broke.
 */
export async function compactSession(id: string, focus?: string): Promise<CompactResult> {
  return request<CompactResult>("POST", `/api/sessions/${segment(id)}/compact`, {
    focus: focus && focus.trim() ? focus.trim() : null,
  });
}

/**
 * Delete a conversation and everything recorded under it. A 409 means a
 * turn is running on it; the server's own message says so.
 */
export async function deleteSession(id: string): Promise<void> {
  await request<void>("DELETE", `/api/sessions/${segment(id)}`);
}

/**
 * Copy a conversation up to its `answer`th answer into a new one, and
 * return the new id. The source is left as it was. `answer` counts the
 * assistant messages with text, from one, which is what the page draws.
 * A 409 means a turn is running on the source; a 400 means there is no
 * such answer.
 */
export async function branchSession(id: string, answer: number): Promise<string> {
  const created = await request<{ id: string }>("POST", `/api/sessions/${segment(id)}/branch`, {
    answer,
  });
  return created.id;
}

/**
 * Send a user message. The server answers 202 and the result arrives on the
 * event stream. A 409 means a turn is already running.
 *
 * `memory` asks the server to read earlier conversations before answering
 * this one. It defaults to off and is passed per message rather than held
 * per session, because a recall spends context and puts text from old
 * conversations, tool results and fetched pages included, in front of the
 * model. That is a thing to choose each time, not a mode to leave on.
 *
 * `attachments` are saved in the workspace by the server, which picks where.
 */
export async function sendTurn(
  id: string,
  message: string,
  memory = false,
  skill?: string,
  connection?: { connection: string; model: string },
  attachments: UploadFile[] = [],
): Promise<void> {
  try {
    // `skill` is a name the server checks against the installed listing; it
    // is sent only when the message's leading token is a real skill, and it
    // never carries a body. Omitted when absent so an older server sees
    // nothing new.
    const body: {
      message: string;
      memory: boolean;
      skill?: string;
      connection?: string;
      model?: string;
      attachments?: UploadFile[];
    } = { message, memory };
    if (attachments.length > 0) {
      body.attachments = attachments;
    }
    if (skill) {
      body.skill = skill;
    }
    // Where this conversation runs. The empty string is the main model.
    if (connection) {
      body.connection = connection.connection;
      body.model = connection.model;
    }
    await request<void>("POST", `/api/sessions/${segment(id)}/turn`, body);
  } catch (error) {
    throw startFailure(error);
  }
}

/**
 * Nothing was running, so nothing was stopped.
 *
 * Worth its own type. The browser only offers a stop control while it thinks a
 * turn is live, so being told otherwise means its idea of the session is out of
 * date, and the fix is to go back to idle rather than to show an error about a
 * turn that already ended.
 */
export class NothingRunningError extends ApiError {
  constructor(message: string) {
    super(409, message);
    this.name = "NothingRunningError";
  }
}

/**
 * Ask the server to stop the running turn. It answers 202 and the run ends a
 * moment later, on the event stream, with `stopped` and then `done`. This
 * resolving is not the end of the turn and must not be treated as one.
 */
export async function stopTurn(id: string): Promise<void> {
  try {
    await request<void>("POST", `/api/sessions/${segment(id)}/stop`);
  } catch (error) {
    if (error instanceof ApiError && error.status === 409) {
      throw new NothingRunningError("no turn is running on this session");
    }
    throw error;
  }
}

/**
 * Send a message into the turn that is running, instead of after it.
 *
 * Resolving means the server is holding it for the agent's next step, not
 * that the model has seen it; the `steered` event says that. A 409 means
 * there is no turn to take it and the caller still has the message.
 */
export async function steerTurn(id: string, message: string): Promise<void> {
  try {
    await request<void>("POST", `/api/sessions/${segment(id)}/steer`, { message });
  } catch (error) {
    if (error instanceof ApiError && error.status === 409) {
      throw new NothingRunningError("no turn is running on this session");
    }
    throw error;
  }
}

/** One reviewing angle a panel can be built from. */
export interface PanelLens {
  name: string;
  /** What a reviewer on this lens is told. Shown so the reader can see
   * what they are asking for rather than only its name. */
  instruction: string;
}

/**
 * The lenses a panel can be built from.
 *
 * Read from the server, never composed here. The browser chooses from a
 * code-defined set and cannot define a lens: a page that could send
 * instructions could send one reviewer the answer it wanted, and the
 * reviewers are supposed to be independent of everything except the
 * material.
 */
export async function getLenses(): Promise<PanelLens[]> {
  const body = await request<{ lenses: PanelLens[] }>("GET", "/api/panel/lenses");
  return body.lenses;
}

/**
 * Launch a review panel over `body`.
 *
 * Answers 202 and the reviewers report on the event stream, the same one
 * a turn uses, ending with `panel_done` and then `done`. Like a turn, it
 * occupies the session: a 409 means one is already running.
 *
 * An empty target is a 400 rather than five agents confidently reviewing
 * nothing at the cost of five requests.
 */
export async function startPanel(
  id: string,
  label: string,
  body: string,
  lenses: string[],
): Promise<void> {
  try {
    await request<void>("POST", `/api/sessions/${segment(id)}/panel`, {
      label,
      body,
      lenses,
    });
  } catch (error) {
    throw startFailure(error);
  }
}

/**
 * What this server can actually do, as opposed to what it was asked to do.
 *
 * Read from the server, never inferred here. Whether `web_search` exists
 * depends on a compile-time feature, on the policy, and on a key in the
 * server's environment, and a page can see none of the three.
 *
 * A server too old to know the route, or one answering something unexpected,
 * comes back as unavailable rather than as an error: an indicator that
 * cannot be shown is not worth an error card, and claiming a capability on a
 * malformed answer is the one outcome to avoid.
 */
export async function getCapabilities(): Promise<Capabilities> {
  const body = await request<Partial<Record<string, unknown>>>("GET", "/api/capabilities");
  const rl = (body?.["rl_studio"] ?? {}) as Record<string, unknown>;
  return {
    web_search: toolAvailability(body?.["web_search"]),
    voice: voiceStatus(body?.["voice"]),
    speech: speechStatus(body?.["speech"]),
    rl_studio: { available: rl["available"] === true },
    code: codeAvailability(body?.["code"]),
  };
}

function codeAvailability(value: unknown): { available: boolean; reason: string | null } {
  const raw = (value ?? {}) as Record<string, unknown>;
  const reason = typeof raw["reason"] === "string" ? raw["reason"] : null;
  // Claiming the view on a malformed answer is the one outcome to avoid.
  return { available: raw["available"] === true, reason };
}

/** One tool call a recorded answer made, with code-derived status. */
export interface WorkLogToolCall {
  name: string;
  status: string;
}

/** A recorded work-log entry with whatever feedback a person has added. */
export interface WorkLogRow {
  id: string;
  session_id: string;
  model: string;
  prompt: string;
  answer: string;
  tool_calls: WorkLogToolCall[];
  feedback: string | null;
  edited_answer: string | null;
  created: number;
}

export interface WorkLogCounts {
  total: number;
  thumbs_up: number;
  thumbs_down: number;
  edited: number;
}

export interface WorkLog {
  counts: WorkLogCounts;
  rows: WorkLogRow[];
}

/** The RL Studio work log and its counts. */
export async function getWorkLog(): Promise<WorkLog> {
  const body = await request<Record<string, unknown>>("GET", "/api/dev/worklog");
  const counts = (body?.["counts"] ?? {}) as Record<string, unknown>;
  const num = (v: unknown): number => (typeof v === "number" ? v : 0);
  return {
    counts: {
      total: num(counts["total"]),
      thumbs_up: num(counts["thumbs_up"]),
      thumbs_down: num(counts["thumbs_down"]),
      edited: num(counts["edited"]),
    },
    rows: Array.isArray(body?.["rows"]) ? (body["rows"] as WorkLogRow[]) : [],
  };
}

/** Record one answer and the person's feedback on it. Returns its id. */
export async function recordWorkLog(entry: {
  session_id: string;
  model: string;
  prompt: string;
  answer: string;
  tool_calls: WorkLogToolCall[];
}): Promise<string> {
  const body = await request<{ id?: string }>("POST", "/api/dev/worklog", entry);
  return typeof body?.id === "string" ? body.id : "";
}

/** Add a thumbs direction and/or an edited better answer to an entry. */
export async function setWorkLogFeedback(
  id: string,
  feedback: { feedback?: string; edited_answer?: string },
): Promise<void> {
  await request("POST", `/api/dev/worklog/${encodeURIComponent(id)}/feedback`, feedback);
}

export interface DatasetPreview {
  sft_count: number;
  preference_count: number;
  sft: { prompt: string; completion: string }[];
  preference: { prompt: string; chosen: string; rejected: string }[];
}

/** Build the SFT and preference datasets from the work log, without training. */
export async function previewDataset(): Promise<DatasetPreview> {
  const body = await request<Record<string, unknown>>("POST", "/api/dev/dataset/preview", {});
  const num = (v: unknown): number => (typeof v === "number" ? v : 0);
  return {
    sft_count: num(body?.["sft_count"]),
    preference_count: num(body?.["preference_count"]),
    sft: Array.isArray(body?.["sft"]) ? (body["sft"] as DatasetPreview["sft"]) : [],
    preference: Array.isArray(body?.["preference"])
      ? (body["preference"] as DatasetPreview["preference"])
      : [],
  };
}

/** Start a fine-tune round over a dataset built from the work log. */
export async function startFineTune(opts: {
  base_model: string;
  method: string;
}): Promise<{ status: string; error?: string; examples?: number }> {
  return await request("POST", "/api/dev/finetune/start", {
    config: {
      run_id: `ft-${Date.now()}`,
      method: opts.method,
      base_model: opts.base_model,
      dataset_path: "",
      learning_rate: 1e-5,
      batch_size: 1,
      iters: 200,
      lora_layers: 8,
      checkpoint_every_steps: 50,
    },
  });
}

function speechStatus(value: unknown): SpeechStatus {
  const record = (value ?? {}) as Record<string, unknown>;
  const voices = Array.isArray(record["voices"])
    ? (record["voices"] as unknown[]).filter((v): v is string => typeof v === "string")
    : [];
  return {
    available: record["available"] === true,
    runtime_reachable: record["runtime_reachable"] === true,
    model_present: record["model_present"] === true,
    endpoint: typeof record["endpoint"] === "string" ? record["endpoint"] : null,
    model: typeof record["model"] === "string" ? record["model"] : null,
    voice: typeof record["voice"] === "string" ? record["voice"] : null,
    voices,
    detail: typeof record["detail"] === "string" ? record["detail"] : "Speech is unavailable.",
  };
}

export async function getSpeechStatus(): Promise<SpeechStatus> {
  return speechStatus(await request<unknown>("GET", "/api/speech/status"));
}

/** The voices a speech model offers, from `/api/speech/voices`. */
export async function getSpeechVoices(model?: string): Promise<string[]> {
  const query = model ? `?model=${encodeURIComponent(model)}` : "";
  const body = await request<{ voices?: unknown }>("GET", `/api/speech/voices${query}`);
  return Array.isArray(body?.voices)
    ? body.voices.filter((v): v is string => typeof v === "string")
    : [];
}

/** Split text into speakable chunks server-side, reusing the one chunker. */
export async function speechChunks(text: string): Promise<string[]> {
  const body = await request<{ chunks?: unknown }>("POST", "/api/speech/chunks", { text });
  return Array.isArray(body?.chunks)
    ? body.chunks.filter((c): c is string => typeof c === "string")
    : [];
}

/**
 * Synthesize one chunk of text and hand back the audio. A binary body, so it
 * does not go through `request`, which expects JSON. The text stays on
 * loopback: the server refuses any endpoint that is not on this machine.
 */
export async function speak(text: string, model?: string, voice?: string): Promise<Blob> {
  const headers: Record<string, string> = { "content-type": "application/json" };
  const token = apiToken();
  if (token) {
    headers["authorization"] = `Bearer ${token}`;
  }
  let response: Response;
  try {
    response = await fetch(url("/api/speech"), {
      method: "POST",
      headers,
      body: JSON.stringify({ text, model, voice }),
    });
  } catch {
    throw new ApiError(0, "cannot reach the zorp server to speak");
  }
  if (!response.ok) {
    const detail = (await response.text().catch(() => "")).trim();
    throw new ApiError(response.status, detail || `speech failed with ${response.status}`);
  }
  return await response.blob();
}

function toolAvailability(value: unknown): ToolAvailability {
  const record = (value ?? {}) as Record<string, unknown>;
  const available = record["available"] === true;
  const detail = typeof record["detail"] === "string" ? record["detail"] : "";
  return { available, detail };
}

function voiceStatus(value: unknown): VoiceStatus {
  const record = (value ?? {}) as Record<string, unknown>;
  return {
    available: record["available"] === true,
    runtime_reachable: record["runtime_reachable"] === true,
    model_present: record["model_present"] === true,
    setup_available: record["setup_available"] === true,
    endpoint: typeof record["endpoint"] === "string" ? record["endpoint"] : null,
    model: typeof record["model"] === "string" ? record["model"] : null,
    stage: voiceStage(record["stage"]),
    detail: typeof record["detail"] === "string" ? record["detail"] : "Voice input is unavailable.",
  };
}

export async function getVoiceStatus(): Promise<VoiceStatus> {
  const value = await request<unknown>("GET", "/api/voice/status");
  return voiceStatus(value);
}

/** Wait for the local runtime to report that its configured model is ready. */
export async function waitForVoiceModel(onEvent: (event: VoiceWaitEvent) => void): Promise<void> {
  let terminalError = "";
  await readVoiceStream("/api/voice/wait", "wait for the voice model", (event) => {
    onEvent(event);
    if (event.status === "error") terminalError = event.detail;
  });
  if (terminalError) throw new ApiError(0, terminalError);
}

async function readVoiceStream(
  path: string,
  action: string,
  onEvent: (event: VoiceWaitEvent) => void,
): Promise<void> {
  let response: Response;
  try {
    response = await fetch(url(path), voiceWaitRequest(apiToken()));
  } catch {
    throw new ApiError(0, `cannot reach the zorp server to ${action}`);
  }
  if (!response.ok) {
    const detail = (await response.text().catch(() => "")).trim();
    throw new ApiError(response.status, detail || `could not ${action}`);
  }
  if (!response.body) throw new ApiError(response.status, "the voice readiness stream was empty");
  await readVoiceWaitStream(response.body, onEvent);
}

function voiceStage(value: unknown): VoiceWaitEvent["stage"] | null {
  return value === "creating_environment" ||
    value === "installing" ||
    value === "downloading_model" ||
    value === "loading" ||
    value === "ready" ||
    value === "error"
    ? value
    : null;
}

export async function transcribeVoice(recording: Blob): Promise<VoiceTranscription> {
  const headers: Record<string, string> = {
    "content-type": recording.type || "audio/webm",
  };
  const token = apiToken();
  if (token) headers["authorization"] = `Bearer ${token}`;
  let response: Response;
  try {
    response = await fetch(url("/api/voice/transcribe"), {
      method: "POST",
      headers,
      body: recording,
    });
  } catch {
    throw new ApiError(0, "cannot reach the zorp server to transcribe the recording");
  }
  const body = await response.text();
  if (!response.ok) throw new ApiError(response.status, body.trim() || "voice transcription failed");
  let parsed: unknown;
  try {
    parsed = JSON.parse(body);
  } catch {
    throw new ApiError(response.status, "voice transcription returned invalid JSON");
  }
  const record = parsed as Partial<VoiceTranscription>;
  if (typeof record.text !== "string" || typeof record.language !== "string") {
    throw new ApiError(response.status, "voice transcription returned no text or language");
  }
  return { text: record.text, language: record.language };
}

/**
 * Whether Zorp mode can run on this server, and whether it forecasts.
 *
 * `available` is what the server binary was built with: the research
 * feature is opt-in, so an ordinary chat server answers false and the
 * page can say why the control is off.
 *
 * `forecasting` reads the server's `ZORP_FORECAST`. It is reported and
 * never set from here. A forecast costs an extra model call on every
 * attempt, it is off by default, and one browser flipping it would
 * change what the whole server does for everyone using it.
 */
export interface InvestigateStatus {
  available: boolean;
  forecasting: boolean;
}

export async function getInvestigateStatus(): Promise<InvestigateStatus> {
  return request<InvestigateStatus>("GET", "/api/investigate/status");
}

/** The pre-registration a first attempt on a track has to commit to. */
export interface Preregistration {
  metric_name: string;
  kill_threshold: number;
  threshold_direction: "lower-is-better" | "higher-is-better";
}

/**
 * Run one pre-registered `investigate` attempt on this session.
 *
 * There is no aryabhatta engine to call: aryabhatta is a record plus
 * readers and ships no command. `investigate` is what writes to it, so
 * this is what Zorp mode runs, and `getLedger` is what reads back what
 * landed.
 *
 * Answers 202 and reports on the event stream, the same one a turn uses,
 * ending with `investigate_done` and then `done`. Like a turn it
 * occupies the session: a 409 means one is already running.
 *
 * `prereg` is required on the first attempt for a question and must
 * match the record on every later one. Leaving it out means "use what is
 * already recorded".
 */
export async function startInvestigate(
  id: string,
  question: string,
  prereg: Preregistration | null,
  interactiveCheckpoints = false,
): Promise<void> {
  try {
    await request<void>("POST", `/api/sessions/${segment(id)}/investigate`, {
      question,
      metric_name: prereg?.metric_name ?? null,
      kill_threshold: prereg?.kill_threshold ?? null,
      threshold_direction: prereg?.threshold_direction ?? null,
      interactive_checkpoints: interactiveCheckpoints,
    });
  } catch (error) {
    throw startFailure(error);
  }
}

/**
 * Answer the research checkpoint a run is parked on.
 *
 * Its own route and not a flag on `approve`, because the two questions
 * are not the same one and an answer landing on the wrong gate would
 * kill a track because somebody declined a `run_command`.
 *
 * A 409 means nothing was waiting, which is what a stale click from a
 * reloaded page looks like.
 */
export async function resolveCheckpoint(
  sessionId: string,
  allow: boolean,
): Promise<void> {
  await request<void>("POST", `/api/sessions/${segment(sessionId)}/checkpoint`, { allow });
}

/**
 * End a Zorp mode run after the attempt that is running now.
 *
 * Not a stop. A stop cancels the agent where it stands and the run
 * produces no write-up; this lets the attempt finish and be recorded,
 * skips the attempts that would have followed, and still writes the
 * track up over what actually happened.
 *
 * One way only. There is no call that clears it, because a run told to
 * wind down and then told to carry on is a run whose attempt count
 * nobody can state afterwards.
 */
export async function stopAfterAttempt(sessionId: string): Promise<void> {
  await request<void>(
    "POST",
    `/api/sessions/${segment(sessionId)}/investigate/stop-after`,
  );
}

/** One input an attempt was recorded as having run under. */
export interface LedgerCondition {
  key: string;
  value: string;
}

/**
 * One forecast, as recorded before the attempt ran.
 *
 * There is no `assumptions` field and there must not be one. It is the
 * one model-authored text column on that table, and no read path names
 * it, which is what keeps the subsystem's integrity rules cheap to
 * check.
 */
export interface LedgerExpectation {
  metric_key: string;
  expected_value: number;
  interval_low: number;
  interval_high: number;
  confidence: number;
}

/** One recorded outcome. */
export interface LedgerMetric {
  key: string;
  value: string;
}

/** One attempt, with what went in and what came out. */
export interface LedgerExperiment {
  id: string;
  status: string;
  conditions: LedgerCondition[];
  expectations: LedgerExpectation[];
  metrics: LedgerMetric[];
}

/**
 * A track's whole recorded ledger.
 *
 * `present` separates two things that must not look the same on the
 * page: an empty ledger, which is the honest state for a record nobody
 * has fed, and no run record at all.
 */
export interface Ledger {
  track_id: string;
  present: boolean;
  forecasting: boolean;
  experiments: LedgerExperiment[];
}

/**
 * Read back what a question's attempts recorded.
 *
 * A read and nothing else. It runs no attempt, asks no model anything,
 * and creates no run record that is not already there.
 */
export async function getLedger(question: string): Promise<Ledger> {
  return request<Ledger>("GET", `/api/investigate/ledger?question=${segment(question)}`);
}

/**
 * The directory the agent works in.
 *
 * `scratch` is the server's answer and never something this page works out
 * from `path`. Where generated files land is the server's rule, and a page
 * that joined `"scratch"` onto a path would be a second copy of that rule,
 * silently wrong the day the server changed it.
 */
export interface Workspace {
  path: string | null;
  scratch: string | null;
  source: "flag" | "env" | "saved" | "none";
  configured: boolean;
}

/** One subdirectory the browse endpoint listed. */
export interface WorkspaceEntry {
  name: string;
  path: string;
}

/** One directory, its parent, and the subdirectories inside it. */
export interface WorkspaceListing {
  path: string;
  parent: string | null;
  entries: WorkspaceEntry[];
}

/** Read which directory the agent is working in, and where it came from. */
export async function getWorkspace(): Promise<Workspace> {
  return request<Workspace>("GET", "/api/workspace");
}

/**
 * Change it. A 400 means the server refused the path and its body is the
 * sentence to show; a 409 means a turn is running and it will not move
 * underneath one.
 */
export async function setWorkspace(path: string): Promise<Workspace> {
  return request<Workspace>("PUT", "/api/workspace", { path });
}

/**
 * List the subdirectories of one directory, or of the user's home when
 * asked for nothing. Subdirectories only: this picks a place to work, not a
 * file.
 */
export async function browseWorkspace(path?: string): Promise<WorkspaceListing> {
  const query = path ? `?path=${encodeURIComponent(path)}` : "";
  const listing = await request<WorkspaceListing>("GET", `/api/workspace/browse${query}`);
  return {
    path: listing?.path ?? "",
    parent: listing?.parent ?? null,
    entries: Array.isArray(listing?.entries) ? listing.entries : [],
  };
}

/** Read the effective model settings and where each field came from. */
export async function getSettings(): Promise<Settings> {
  return request<Settings>("GET", "/api/settings");
}

/**
 * Save a settings change. Rejects (via `ApiError`, status 400) when the
 * server does not recognize the provider string, so the panel can show that
 * inline instead of the save silently doing nothing.
 */
export async function putSettings(update: SettingsUpdate): Promise<Settings> {
  return request<Settings>("PUT", "/api/settings", update);
}

/**
 * List model ids the given base URL serves, OpenAI's `/models` shape. Never
 * throws on an unreachable or misbehaving endpoint: the server always
 * answers 200, with `error` set and `models` empty, so the panel can fall
 * back to its free-text model field instead of showing a request failure for
 * what is usually just "Ollama is not running yet."
 */
export async function listModels(baseUrl: string, apiKey?: string): Promise<ModelsList> {
  // POST, with the key (when there is one) in the body: a secret in a query
  // string is a secret in URLs. The server falls back to its stored key
  // when none is sent, so a reopened panel with a blank key field still
  // lists from a protected endpoint.
  const body: { base_url: string; api_key?: string } = { base_url: baseUrl };
  if (apiKey) {
    body.api_key = apiKey;
  }
  const result = await request<Partial<ModelsList>>("POST", "/api/settings/models", body);
  return {
    models: Array.isArray(result?.models) ? result.models : [],
    details: Array.isArray(result?.details) ? result.details : [],
    error: typeof result?.error === "string" ? result.error : null,
  };
}

/** Check that the currently saved settings actually reach a server. */
export async function testConnection(
  baseUrl?: string,
  apiKey?: string,
): Promise<ConnectionTestResult> {
  // With a base URL, the server probes that candidate and stores nothing.
  // Without one, it probes whatever is already saved. A key typed but not
  // yet saved rides along the same way, so Test checks what is on screen.
  const body: { base_url?: string; api_key?: string } = {};
  if (baseUrl) {
    body.base_url = baseUrl;
  }
  if (apiKey) {
    body.api_key = apiKey;
  }
  return request<ConnectionTestResult>(
    "POST",
    "/api/settings/test",
    Object.keys(body).length > 0 ? body : undefined,
  );
}

/** Resolve a pending approval. Nothing here ever decides on the user's behalf. */
export async function approve(
  sessionId: string,
  approvalId: string,
  allow: boolean,
): Promise<void> {
  await request<void>("POST", `/api/sessions/${segment(sessionId)}/approve`, {
    id: approvalId,
    allow,
  });
}

/**
 * Stand this session's approvals down, or put them back up.
 *
 * The server owns this: it answers with the state it now holds, and that
 * answer is what the page draws. Nothing here assumes the request worked.
 *
 * It is per session and it is not stored anywhere, so a new chat asks again
 * and so does a restarted server. What it never does is widen what the agent
 * is allowed to attempt: the hard denylist refuses the same commands either
 * way, because the policy decides before anyone is asked anything.
 */
export async function setAutoApprove(sessionId: string, on: boolean): Promise<boolean> {
  const result = await request<{ auto_approve?: unknown }>(
    "POST",
    `/api/sessions/${segment(sessionId)}/auto-approve`,
    { on },
  );
  return result?.auto_approve === true;
}

/** What the server says this session is currently doing about approvals. */
export async function getAutoApprove(sessionId: string): Promise<boolean> {
  const result = await request<{ auto_approve?: unknown }>(
    "GET",
    `/api/sessions/${segment(sessionId)}/auto-approve`,
  );
  return result?.auto_approve === true;
}

export type StreamStatus = "connecting" | "open" | "reconnecting" | "closed";

export interface EventStream {
  /** Resolves the first time the stream connects. */
  readonly opened: Promise<void>;
  /** Stop listening. Safe to call more than once. */
  close(): void;
}

/**
 * Subscribe to a session's event stream.
 *
 * The server holds the response open for the life of the session, so this
 * connects once and stays connected across turns. `EventSource` reconnects on
 * its own and replays the last event id it saw, so a connection that really
 * drops resumes rather than losing the middle of a turn. That automatic
 * reconnect is also why the server must not end the response when a turn
 * finishes: the browser would simply open it again, forever.
 *
 * Frames that do not parse are surfaced as error events instead of being
 * dropped, because a chat UI that stalls without saying why is the worst
 * failure here.
 */
export function streamEvents(
  sessionId: string,
  onEvent: (event: ZorpEvent) => void,
  onStatus?: (status: StreamStatus) => void,
): EventStream {
  const source = new EventSource(url(`/api/sessions/${segment(sessionId)}/events`));
  let closed = false;

  let markOpened!: () => void;
  const opened = new Promise<void>((resolve) => {
    markOpened = resolve;
  });

  onStatus?.("connecting");

  source.onopen = () => {
    markOpened();
    if (!closed) {
      onStatus?.("open");
    }
  };

  source.onmessage = (message: MessageEvent<string>) => {
    if (closed) {
      return;
    }
    const seq = Number(message.lastEventId);
    let parsed: unknown;
    try {
      parsed = JSON.parse(message.data);
    } catch {
      onEvent({
        seq: Number.isFinite(seq) ? seq : 0,
        type: "error",
        message: "the server sent an event that could not be read",
      });
      return;
    }
    if (!isZorpEvent(parsed)) {
      onEvent({
        seq: Number.isFinite(seq) ? seq : 0,
        type: "error",
        message: "the server sent an event with no recognisable type",
      });
      return;
    }
    onEvent(parsed);
  };

  source.onerror = () => {
    if (closed) {
      return;
    }
    // A browser that gives up sets CLOSED. Anything else is a retry in flight.
    onStatus?.(source.readyState === EventSource.CLOSED ? "closed" : "reconnecting");
  };

  return {
    opened,
    close() {
      if (closed) {
        return;
      }
      closed = true;
      source.close();
      onStatus?.("closed");
    },
  };
}

/**
 * Every event type the browser will accept.
 *
 * A record keyed by the union rather than `new Set<ZorpEventType>([...])`,
 * because that form happily accepts a *subset*. Adding `assistant_delta` to
 * the union above and forgetting it here typechecked cleanly and then
 * rejected every streamed fragment at runtime as an unrecognised event. A
 * record makes a missing variant a compile error instead.
 */
const EVENT_TYPES_BY_NAME: Record<ZorpEventType, true> = {
  working: true,
  working_done: true,
  tool_started: true,
  tool: true,
  verify: true,
  notice: true,
  assistant_delta: true,
  assistant_withdrawn: true,
  steered: true,
  assistant: true,
  approval_request: true,
  context: true,
  compacting: true,
  compacted: true,
  memory: true,
  session_title: true,
  error: true,
  stopped: true,
  reviewer_started: true,
  reviewer_finished: true,
  reviewer_failed: true,
  panel_done: true,
  investigate_done: true,
  investigate_progress: true,
  checkpoint_request: true,
  done: true,
};

const EVENT_TYPES: ReadonlySet<string> = new Set(Object.keys(EVENT_TYPES_BY_NAME));

function isZorpEvent(value: unknown): value is ZorpEvent {
  if (typeof value !== "object" || value === null) {
    return false;
  }
  const candidate = value as { type?: unknown; seq?: unknown };
  return typeof candidate.type === "string" && EVENT_TYPES.has(candidate.type);
}

/** One file the artifact pane can open. */
export interface Artifact {
  path: string;
  bytes: number;
  /**
   * Last modified, milliseconds since the epoch, or 0 when the server could
   * not tell. This is what lets the pane notice that a run wrote something:
   * it snapshots the listing when a turn starts and compares afterwards. Size
   * alone would miss a rewrite that landed on the same length.
   */
  modified_ms: number;
}

export interface ArtifactListing {
  files: Artifact[];
  /** The server capped the list. Saying so beats implying it is complete. */
  truncated: boolean;
}

export async function listArtifacts(): Promise<ArtifactListing> {
  return request<ArtifactListing>("GET", "/api/artifacts");
}

/**
 * The address of one artifact. Also what the sandboxed iframe navigates to
 * for the types that only ever load there. The token, if there is one, rides
 * along via `url`.
 */
export function artifactUrl(path: string): string {
  return url(`/api/artifacts/raw?path=${encodeURIComponent(path)}`);
}

/**
 * The URL an `<img>` loads a custom emoji from. Through `url`, so it carries
 * the API base and the `?token=` the route's gate needs: an `<img>` cannot
 * send the `Authorization` header, so a bare relative path would 401 on a
 * token-protected or separate-origin server.
 */
export function emojiUrl(name: string): string {
  return url(`/api/emoji/${encodeURIComponent(name)}`);
}

/**
 * The text of an artifact, for the markdown renderer.
 *
 * Only ever called for the types the pane renders itself. A `.svg`, a
 * `.html` or a `.pdf` is never fetched into the page: those are addressed by
 * URL from a frame, so the browser loads them somewhere this page cannot be
 * reached from. The office formats are read on the server, so what this
 * fetches for them is text and never the file. See `artifact-view.ts`.
 *
 * `as=text` is what asks the server for the words in a document rather than
 * the document. It is the fallback path for a PDF, on a browser with no
 * viewer to hand the file to, and it changes nothing for any other type.
 */
export async function readArtifact(path: string): Promise<string> {
  const response = await fetch(textUrl(artifactUrl(path)), { headers: authHeaders() });
  if (!response.ok) {
    throw new ApiError(response.status, (await response.text()) || response.statusText);
  }
  return response.text();
}

function authHeaders(): Record<string, string> {
  const token = apiToken();
  return token ? { authorization: `Bearer ${token}` } : {};
}

/* ------------------------------------------------------------------ */
/* conversation search                                                 */
/* ------------------------------------------------------------------ */

/**
 * Whether this server can search the conversations it holds.
 *
 * Answered by every build, including one compiled without the feature, so
 * the page can hide the search box for a reason it can name instead of
 * hiding it because a request 404'd.
 */
export interface RecallStatus {
  available: boolean;
  /** Why not, in the server's own words. Null when it is available. */
  reason: string | null;
  /** The loopback endpoint the vectors would come from. */
  endpoint: string | null;
  model: string | null;
  /** Conversations represented in the derived index. */
  conversations: number;
  /** Conversations in the source store. Missing on older servers. */
  store_conversations?: number;
  chunks: number;
  /** Automatic indexer state. Missing on older servers. */
  running?: boolean;
  ready?: boolean;
  /**
   * Whether a turn can be told to read this index, as opposed to only the
   * sidebar being able to search it. A separate build-time choice, so the
   * page asks rather than assuming that one implies the other.
   */
  memory: boolean;
}

/** One conversation that matched, and the message in it that matched best. */
export interface RecallHit {
  id: string;
  title: string;
  seq: number;
  role: string;
  snippet: string;
  /** Cosine similarity. Ranks this result list and means nothing outside it. */
  score: number;
}

export async function recallStatus(): Promise<RecallStatus> {
  return request<RecallStatus>("GET", "/api/recall/status");
}

/**
 * Search. Returns the raw rows: `conversation-search.ts` is what checks
 * their shape, because it is the thing that puts them on the page.
 */
export async function recallSearch(
  query: string,
  limit?: number,
  project?: string,
): Promise<unknown> {
  const cap = limit === undefined ? "" : `&limit=${encodeURIComponent(String(limit))}`;
  // A project nothing is filed under matches nothing, which is what a
  // filter does. The server does not treat it as an error and neither does
  // this, because the page only ever sends an id it just listed.
  const scope = project ? `&project=${encodeURIComponent(project)}` : "";
  const body = await request<{ hits?: unknown }>(
    "GET",
    `/api/recall/search?q=${encodeURIComponent(query)}${cap}${scope}`,
  );
  return body?.hits;
}

/* ------------------------------------------------------------------ */
/* MCP servers                                                         */
/* ------------------------------------------------------------------ */

export interface McpServerSummary {
  name: string;
  transport: string;
  command?: string[];
  args?: string[];
  url?: string;
  env_keys: string[];
  header_keys: string[];
  trust: string;
  timeout_secs?: number;
  loaded: boolean;
}

export interface McpListing {
  servers: McpServerSummary[];
  loads_servers: boolean;
  why: string;
  sources: string[];
  warning: string | null;
}

export async function fetchMcp(): Promise<McpListing> {
  return request<McpListing>("GET", "/api/mcp");
}

/* ------------------------------------------------------------------ */
/* state on disk and data reset                                        */
/* ------------------------------------------------------------------ */

export interface DataFile {
  label: string;
  what: string;
  path: string;
  env_var: string;
  exists: boolean;
  bytes: number | null;
}

export interface DataState {
  files: DataFile[];
  reset_note: string;
}

export async function fetchDataState(): Promise<DataState> {
  return request<DataState>("GET", "/api/data");
}

export async function clearAllSessions(): Promise<{ deleted_sessions: number }> {
  return request<{ deleted_sessions: number }>("DELETE", "/api/sessions");
}

export async function deleteRecallIndex(): Promise<{ removed: string[] }> {
  return request<{ removed: string[] }>("DELETE", "/api/recall/index");
}

export async function resetSettings(): Promise<{ removed: string[]; settings: Settings; note: string }> {
  return request<{ removed: string[]; settings: Settings; note: string }>("DELETE", "/api/settings");
}

/* ------------------------------------------------------------------ */
/* doctor                                                              */
/* ------------------------------------------------------------------ */

export interface DoctorCheck {
  health: "ok" | "bad" | "off" | "note";
  label: string;
  detail: string;
}

export interface DoctorReport {
  version: string;
  healthy: boolean;
  base_url: string;
  checks: DoctorCheck[];
}

export async function fetchDoctor(probe = false): Promise<DoctorReport> {
  return request<DoctorReport>("GET", probe ? "/api/doctor?probe=1" : "/api/doctor");
}

/* ------------------------------------------------------------------ */
/* agents                                                              */
/* ------------------------------------------------------------------ */

export interface AgentSummary {
  name: string;
  scope: "user" | "workspace";
  description: string | null;
  model: string | null;
  tools: string[] | null;
  approval_preset: string | null;
  wants_privilege: boolean;
  privilege_summary: string[];
  trusted: boolean;
  fully_applied: boolean;
  broken: string | null;
}

export interface AgentListing {
  agents: AgentSummary[];
  default: string;
}

export interface AgentDetail extends AgentSummary {
  system_prompt: string | null;
  path: string;
}

export async function fetchAgents(): Promise<AgentListing> {
  return request<AgentListing>("GET", "/api/agents");
}

export async function fetchAgent(scope: string, name: string): Promise<AgentDetail> {
  return request<AgentDetail>("GET", `/api/agents/${segment(scope)}/${segment(name)}`);
}

export async function trustAgent(scope: string, name: string): Promise<{ trusted: boolean; hash: string }> {
  return request<{ trusted: boolean; hash: string }>("POST", `/api/agents/${segment(scope)}/${segment(name)}/trust`, {});
}

export async function setSessionAgent(id: string, agent: string | null): Promise<void> {
  return request<void>("PUT", `/api/sessions/${segment(id)}/agent`, { agent });
}

/* ------------------------------------------------------------------ */
/* developer mode / pretraining                                        */
/* ------------------------------------------------------------------ */

export interface DevStatusResponse {
  environment_status: string;
  python_path?: string | null;
}

export interface DevSetupResponse {
  status: string;
  error?: string;
}

export interface ArchitectureRecipe {
  name: string;
  family: string;
  vocab_size: number;
  max_position_embeddings: number;
  hidden_size: number;
  intermediate_size: number;
  num_hidden_layers: number;
  num_attention_heads: number;
  num_key_value_heads: number;
  rms_norm_eps: number;
  rope_theta: number;
  qk_norm: boolean;
  tie_word_embeddings: boolean;
}

export interface ParameterBreakdown {
  embedding_params: number;
  attention_params: number;
  mlp_params: number;
  norm_params: number;
  total_params: number;
}

export interface DevRecipesResponse {
  recipes: ArchitectureRecipe[];
  default_breakdown: ParameterBreakdown;
}

export interface TokenizerConfig {
  name: string;
  vocab_size: number;
  special_tokens?: string[];
  keep_combining_marks?: boolean;
}

export interface TokenInspection {
  tokens: string[];
  ids: number[];
  char_count: number;
  token_count: number;
  compression_chars_per_token: number;
}

export interface InspectTokensResponse {
  result?: TokenInspection;
  error?: string;
}

export interface TrainingJobConfig {
  run_id: string;
  dataset_id: string;
  tokenizer_name: string;
  recipe_name: string;
  batch_size: number;
  gradient_accumulation_steps: number;
  learning_rate: number;
  warmup_steps: number;
  max_tokens: number;
  checkpoint_every_steps: number;
  sample_every_steps: number;
  /** Where the trained tokenizer lives. Absent means synthetic tokens. */
  tokenizer_dir?: string;
  /** The corpus to train on. Absent means synthetic tokens. */
  dataset_path?: string;
  /**
   * A checkpoint to carry on from, as the registry listing named it. The
   * server looks it up in the registry and refuses anything it did not list.
   * Absent means a fresh run.
   */
  resume_from?: string;
  /** Where to keep the encoded corpus so a resumed run skips encoding it. */
  token_cache?: string;
}

export interface CheckpointMetadata {
  run_id: string;
  step: number;
  loss: number;
  checkpoint_dir: string;
  created_at_iso: string;
}

export interface DevModelsResponse {
  models: CheckpointMetadata[];
}

export interface DevServeResponse {
  status: string;
  port?: number;
  base_url?: string;
  error?: string;
}

export type TrainEvent =
  | {
      type: "init";
      parameters: number;
      device: string;
      memory_total_gb: number;
      // "corpus" or "synthetic". Absent means the run did not say, which
      // the page reports as such rather than guessing either one.
      data?: string;
      corpus_tokens?: number;
      dropped_tokens?: number;
      val_tokens?: number;
      encode_seconds?: number;
      // Absent is not a miss, and absent resumed_from_step is a fresh run.
      token_cache_hit?: boolean;
      resumed_from_step?: number;
      resumed_from?: string;
    }
  | {
      type: "step";
      step: number;
      loss: number;
      lr: number;
      tokens: number;
      tok_per_sec: number;
      memory_gb: number;
      eta_seconds: number;
      // Only on the steps the run evaluated its held-out tokens.
      val_loss?: number;
      peak_memory_gb?: number;
    }
  | { type: "sample"; step: number; prompt: string; output: string }
  | { type: "checkpoint"; step: number; loss: number; path: string }
  | { type: "val"; step: number; loss: number }
  | { type: "done" }
  | { type: "error"; message: string };

export async function getDevStatus(): Promise<DevStatusResponse> {
  return request<DevStatusResponse>("GET", "/api/dev/status");
}

export async function setupDevEnvironment(): Promise<DevSetupResponse> {
  return request<DevSetupResponse>("POST", "/api/dev/environment/setup", {});
}

export async function getDevRecipes(): Promise<DevRecipesResponse> {
  return request<DevRecipesResponse>("GET", "/api/dev/recipes");
}

export async function inspectDevTokens(
  tokenizerDir: string,
  text: string,
): Promise<InspectTokensResponse> {
  return request<InspectTokensResponse>("POST", "/api/dev/tokenizer/inspect", {
    tokenizer_dir: tokenizerDir,
    text,
  });
}

export async function trainDevTokenizer(
  datasetPath: string,
  outputDir: string,
  config?: TokenizerConfig,
): Promise<{ status: string; error?: string }> {
  return request<{ status: string; error?: string }>("POST", "/api/dev/tokenizer/train", {
    dataset_path: datasetPath,
    output_dir: outputDir,
    config,
  });
}

export async function startDevTrain(
  runDir: string,
  config: TrainingJobConfig,
  recipe?: ArchitectureRecipe | Record<string, unknown>,
): Promise<{ status: string; error?: string }> {
  return request<{ status: string; error?: string }>("POST", "/api/dev/train/start", {
    run_dir: runDir,
    config,
    recipe,
  });
}

export async function pauseDevTrain(): Promise<{ status: string; error?: string }> {
  return request<{ status: string; error?: string }>("POST", "/api/dev/train/pause", {});
}

export async function resumeDevTrain(): Promise<{ status: string; error?: string }> {
  return request<{ status: string; error?: string }>("POST", "/api/dev/train/resume", {});
}

export async function stopDevTrain(): Promise<{ status: string; error?: string }> {
  return request<{ status: string; error?: string }>("POST", "/api/dev/train/stop", {});
}

export async function listDevModels(): Promise<DevModelsResponse> {
  return request<DevModelsResponse>("GET", "/api/dev/models");
}

export async function serveDevModel(id: string): Promise<DevServeResponse> {
  return request<DevServeResponse>("POST", `/api/dev/models/${segment(id)}/serve`, {});
}

/**
 * One Dreaming-mode suggestion: a proposal drawn from the person's own
 * conversations, doing nothing until they accept it.
 *
 * `wording` is the one model-authored field and is labelled as such; the page
 * puts it on through `textContent` like every other string a model wrote.
 * `evidence_ids` are the conversations it came from, which the card links to.
 */
export interface DreamSuggestion {
  id: string;
  kind: string;
  /** Model-authored. Rendered through `textContent`, never as HTML. */
  wording: string;
  evidence_ids: string[];
  created: number;
}

/** What `GET /api/dreams` answers. */
export interface DreamList {
  available: boolean;
  /** Whether the automatic background pass is on (`ZORP_DREAM`). */
  enabled: boolean;
  suggestions: DreamSuggestion[];
}

/** The open suggestions, newest first. In every build. */
export async function listDreams(): Promise<DreamList> {
  const body = await request<DreamList>("GET", "/api/dreams");
  return {
    available: Boolean(body?.available),
    enabled: Boolean(body?.enabled),
    suggestions: Array.isArray(body?.suggestions) ? body.suggestions : [],
  };
}

/** Run one pass now and report how many suggestions it added. */
export async function runDreamPass(): Promise<{ recorded: number }> {
  const body = await request<{ recorded?: number }>("POST", "/api/dreams/run", {});
  return { recorded: typeof body?.recorded === "number" ? body.recorded : 0 };
}

/**
 * Accept a suggestion: create the project or flavor it proposes. A 409 means
 * a flavor accept needs a workspace and none is chosen; a 404 means the
 * suggestion is gone.
 */
export async function acceptDream(
  id: string,
): Promise<{ created: string; name?: string; filed?: number; path?: string; trusted?: boolean }> {
  return request("POST", `/api/dreams/${segment(id)}/accept`, {});
}

/** Dismiss a suggestion so its pattern is not raised again. */
export async function dismissDream(id: string): Promise<void> {
  await request<void>("POST", `/api/dreams/${segment(id)}/dismiss`, {});
}


// ---------------------------------------------------------------- code intelligence (#358)
//
// Every string these return is repository text or model text, and the view
// puts each one on the page through `textContent`. The shapes mirror
// `zorp-web/src/code.rs` field for field.

/** One symbol from the code index. */
export interface CodeSymbol {
  id: string;
  path: string;
  language: string;
  kind: string;
  name: string;
  qualified_name: string;
  container: string | null;
  signature: string;
  start_line: number;
  end_line: number;
}

/** The evidence for one link: where it is written and whether code settled it. */
export interface CodeEdge {
  kind: string;
  resolution: "resolved" | "unresolved";
  /** Null exactly when resolved; the server's schema refuses anything else. */
  reason: string | null;
  written: string;
  path: string;
  line: number;
  column: number;
}

export interface CodeLink {
  /** Null when the far end is not a symbol in this index. */
  symbol: CodeSymbol | null;
  edge: CodeEdge;
}

export interface CodeLinks {
  rows: CodeLink[];
  truncated: boolean;
}

export interface CodeImpact {
  depth: number;
  truncated: boolean;
  paths: { certainty: "certain" | "possible"; hops: { symbol: CodeSymbol; edge: CodeEdge }[] }[];
}

export interface CodeFile {
  path: string;
  language: string;
  size: number;
  has_parse_errors: boolean;
}

export interface CodeFiles {
  files: CodeFile[];
  truncated: boolean;
}

export interface CodeSource {
  path: string;
  language: string;
  text: string;
  /** The file changed since it was indexed, so line numbers may not match. */
  stale: boolean;
}

export interface CodeIndexStatus {
  workspace: string | null;
  running: boolean;
  progress: { seen: number; indexed: number };
  last: { finished_at: number; error: string | null } | null;
  index: { files: number; symbols: number; edges: number; problems: number } | null;
  error: string | null;
}

/** Where pressing Explain would send the code. */
export interface ExplainTarget {
  id: string;
  host: string;
  on_this_machine: boolean;
}

export interface Explanation {
  facts: {
    authored_by: "code";
    symbol: CodeSymbol;
    callers: CodeLinks;
    callees: CodeLinks;
    importers: CodeLinks;
    impact: CodeImpact;
  };
  reading: {
    authored_by: "model";
    fields: Record<string, string>;
    created_at: number;
  };
  model: ExplainTarget;
  cached: boolean;
}

export async function startCodeIndex(): Promise<void> {
  await request<unknown>("POST", "/api/code/index");
}

export async function getCodeIndexStatus(): Promise<CodeIndexStatus> {
  return request<CodeIndexStatus>("GET", "/api/code/index/status");
}

export async function getCodeFiles(): Promise<CodeFiles> {
  return request<CodeFiles>("GET", "/api/code/files");
}

export async function getCodeFile(path: string): Promise<CodeSource> {
  return request<CodeSource>("GET", `/api/code/file?path=${segment(path)}`);
}

export async function getCodeSymbols(path: string): Promise<{ rows: CodeSymbol[]; truncated: boolean }> {
  return request("GET", `/api/code/symbols?path=${segment(path)}`);
}

export async function getCodeLinks(
  id: string,
  which: "callers" | "callees" | "importers",
): Promise<CodeLinks> {
  return request<CodeLinks>("GET", `/api/code/symbols/${segment(id)}/${which}`);
}

export async function getCodeImpact(id: string): Promise<CodeImpact> {
  return request<CodeImpact>("GET", `/api/code/symbols/${segment(id)}/impact`);
}

/** A diagram in the workspace, as `GET /api/code/diagrams` lists it (#367). */
export interface CodeDiagramSummary {
  id: number;
  path: string;
  start_line: number;
  format: "mermaid" | "plantuml";
  kind: string;
  components: number;
  arrows: number;
  linked: number;
}

/**
 * A box in a diagram matched to a code name by its words. `inferred` is
 * always true: a name match is never a checked dependency.
 */
export interface CodeDiagramLink {
  target_kind: "symbol" | "file" | "directory" | "crate";
  target: string;
  target_path: string;
  target_name: string;
  strength: "exact" | "normalized" | "partial";
  matched: string;
  evidence: string;
  inferred: true;
}

export interface CodeDiagramMentions {
  rows: {
    diagram: CodeDiagramSummary;
    component_key: string;
    component_label: string;
    line: number;
    link: CodeDiagramLink;
  }[];
}

export async function getCodeDiagramMentions(id: string): Promise<CodeDiagramMentions> {
  return request<CodeDiagramMentions>("GET", `/api/code/symbols/${segment(id)}/diagrams`);
}

export async function getExplainTarget(): Promise<ExplainTarget> {
  const body = await request<{ model: ExplainTarget }>("GET", "/api/code/explain/target");
  return body.model;
}

export async function explainSymbol(symbol: string): Promise<Explanation> {
  return request<Explanation>("POST", "/api/code/explain", { symbol });
}

/**
 * One place semantic search found (#369). A similarity between embeddings,
 * computed on this machine: somewhere to look, never a fact about structure.
 */
export interface CodeSearchHit {
  kind: "symbol" | "doc";
  path: string;
  start_line: number;
  end_line: number;
  title: string;
  symbol_id: string | null;
  score: number;
}

export interface CodeSearchResult {
  note: string;
  rows: CodeSearchHit[];
}

export interface CodeSearchStatus {
  workspace: string;
  running: boolean;
  progress: { done: number; total: number };
  last: { finished_at: number; report: Record<string, number> | null; error: string | null } | null;
  index: { units: number; embedder: string; refreshed_at: number } | null;
  error: string | null;
}

export async function startCodeSearchIndex(): Promise<void> {
  await request<unknown>("POST", "/api/code/search/index");
}

export async function getCodeSearchStatus(): Promise<CodeSearchStatus> {
  return request<CodeSearchStatus>("GET", "/api/code/search/status");
}

export async function searchCode(query: string): Promise<CodeSearchResult> {
  return request<CodeSearchResult>("GET", `/api/code/search?q=${encodeURIComponent(query)}`);
}

/** Specialize (ADR 0158): one call per step. The server answers every one
 * with the session's whole state, or `blocked` with what is missing. */
export async function specialize(
  method: "GET" | "POST",
  path: string,
  body?: unknown,
): Promise<Record<string, unknown>> {
  return (await request<Record<string, unknown>>(method, `/api/dev/specialize${path}`, body)) ?? {};
}
