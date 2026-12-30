/**
 * The zorp chat UI.
 *
 * A message list, a composer, a session sidebar, and the two things that make
 * this an agent interface rather than a chat toy: tool activity streamed inline
 * as it happens, and an approval card that stops the agent until a human
 * answers. Nothing here approves anything on its own.
 */

import { renderMarkdown, setCustomEmoji } from "./markdown";
import { StreamedMessage, endsStreamedMessage } from "./streamed-message";
import { answerActions } from "./copy-response";
import { AnswerCount, branchButton } from "./branch";
import { feedbackControls } from "./rl-feedback";
import { recordWorkLog, setWorkLogFeedback } from "./api";
import { SpeechPlayer, speakerButton } from "./speech-output";
import { artifactTree } from "./artifact-tree";
import { clearMeter, showMeter, type MeterElements } from "./context-meter";
import { autoApproveView, renderAutoApprove, type AutoApproveView } from "./approval-mode";
import { attachedNames, PendingAttachments, readUploads } from "./attachments";
import { queueView, renderQueue, type QueueView } from "./message-queue";
import {
  renderSearchIndicator,
  searchIndicatorView,
  type SearchIndicatorView,
} from "./search-indicator";
import {
  renderSandboxIndicator,
  sandboxIndicatorView,
  type SandboxIndicatorView,
} from "./sandbox-indicator";
import {
  renderSkillsIndicator,
  renderSkillsPanel,
  skillsView,
  type SkillsView,
} from "./skills-view";
import {
  SlashMenu,
  applyPick,
  filterSkills,
  leadingSkill,
  slashQuery,
} from "./slash-menu";
import { expandShortcodes } from "./emoji.ts";
import {
  EmojiComplete,
  applyEmojiPick,
  emojiQuery,
  matchEmoji,
  type EmojiMatch,
} from "./emoji-complete.ts";
import { EmojiPicker } from "./emoji-picker.ts";
import {
  renderDialRows,
  slotByNumber,
  slotFields,
  slotFromChord,
  slotIsSet,
  slotName,
} from "./speed-dial";
import { connectionSlug, fillConnectionSelect, renderConnectionRows } from "./connections";
import { setSendControl } from "./send-control";
import { createVoiceInput } from "./voice-input";
import { createVoiceMeter } from "./voice-meter";
import { PanelView } from "./panel-view";
import { ZorpModeView } from "./zorp-mode";
import { SettingsPaneView } from "./settings-pane";
import { AgentsPaneView } from "./agents-pane";
import { DeveloperModeView } from "./developer-mode";
import { CodeView, type CodeApi } from "./code-view";
import {
  explainSymbol,
  getCodeFile,
  getCodeFiles,
  getCodeDiagramMentions,
  getCodeSearchStatus,
  searchCode,
  startCodeSearchIndex,
  getCodeImpact,
  getCodeIndexStatus,
  getCodeLinks,
  getCodeSymbols,
  getExplainTarget,
  startCodeIndex,
} from "./api";
import { sessionFromSearch, searchForSession } from "./session-url";
import { emptySessionRow, sessionRow, UNTITLED } from "./session-row";
import { compactionMarker } from "./compaction-marker";
import { projectGroups } from "./project-group";
import {
  PaneResizer,
  artifactsBounds,
  layoutStore,
  readLayout,
  saveCollapsed,
  saveWidth,
  setSidebarCollapsed,
  sidebarBounds,
  sidebarIsCollapsed,
} from "./layout";
import { PRESET_DEFAULTS, preset, presetFor } from "./providers";
import {
  automaticChoices,
  shouldOnboard,
  modelGroups,
  renderContextNote,
  renderModelGroups,
  type ChoiceGroup,
} from "./onboarding";
import {
  WORKSPACE_REASON,
  WorkspacePicker,
  needsWorkspace,
  workspaceBar,
} from "./workspace";
import { coerceHits, renderNotice, renderResults, summarize } from "./conversation-search";
import { coerceCitations, renderMemoryNote } from "./memory-note";
import { DreamsView } from "./dreams";
import { TryoutView, type TryoutDeps } from "./tryout";
import { callLine, settleLine, startedLine, stateForStatus, toolLine } from "./activity-line";
import { activityGroup as newActivityGroup, type ActivityGroup } from "./activity-group";
import { approvalCard, type ApprovalOutcome } from "./approval-card";
import { checkpointCard, type CheckpointOutcome } from "./checkpoint-card";
import { linkFiles } from "./file-links";
import {
  needsText,
  producedSince,
  showArtifact as showArtifactIn,
  type ArtifactStamp,
  type Pane,
} from "./artifact-view";
import {
  ApiError,
  NothingRunningError,
  TurnBusyError,
  approve,
  getAutoApprove,
  setAutoApprove,
  fetchActiveSkills,
  fetchSkills,
  fetchEmoji,
  addEmoji,
  deleteEmoji,
  emojiUrl,
  getCapabilities,
  branchSession,
  clearAllSessions,
  compactSession,
  createProject,
  deleteProject,
  deleteRecallIndex,
  deleteSession,
  getSession,
  getSettings,
  getWorkspace,
  listModels,
  listProjects,
  listSessions,
  fetchAgents,
  newSession,
  putSettings,
  recallSearch,
  resetSettings,
  setSessionAgent,
  setSessionProject,
  recallStatus,
  sendTurn,
  startPanel,
  startInvestigate,
  getInvestigateStatus,
  getLedger,
  resolveCheckpoint,
  stopAfterAttempt,
  steerTurn,
  stopTurn,
  streamEvents,
  testConnection,
  fetchTryout,
  startTryout,
  cancelTryout,
  watchTryout,
  artifactUrl,
  listArtifacts,
  readArtifact,
  waitForVoiceModel,
  transcribeVoice,
  type ActiveSkillListing,
  type SkillSummary,
  type CustomEmoji,
  type Artifact,
  type EventStream,
  type MemoryEvent,
  type Capabilities,
  type Message,
  type AgentListing,
  type ModelDetail,
  type Preregistration,
  type RecallStatus,
  type Settings,
  type ModelConnection,
  type DialSlot,
  type SettingsSource,
  type SettingsUpdate,
  type ProjectSummary,
  type SessionSummary,
  type StreamStatus,
  type Workspace,
  type ZorpEvent,
  serverIsReachable,
} from "./api";

// The spinner frames the CLI uses, so the two surfaces look related.
const SPINNER_FRAMES = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

// A small slice of the CLI's verb list. One is chosen per turn.
const WORKING_VERBS = [
  "Cogitating",
  "Percolating",
  "Reticulating",
  "Simmering",
  "Spelunking",
  "Synthesizing",
  "Tinkering",
  "Wrangling",
];

// How long to wait for the event stream to connect before sending the message
// anyway. The server backfills from its buffer, so this is belt and braces.
const STREAM_OPEN_TIMEOUT_MS = 1500;

// How long to collect the server's replay when joining an existing session
// before deciding whether it describes a finished turn or a live one.
const CATCH_UP_MS = 400;

// Autoscroll only when the reader is already at the bottom.
const STICK_TO_BOTTOM_PX = 120;

interface Elements {
  app: HTMLElement;
  scrim: HTMLElement;
  sidebar: HTMLElement;
  sidebarResizer: HTMLElement;
  artifactsResizer: HTMLElement;
  sessionList: HTMLElement;
  recall: HTMLElement;
  composerMemory: HTMLElement;
  useMemory: HTMLInputElement;
  composerConnection: HTMLElement;
  connectionSelect: HTMLSelectElement;
  settingsConnectionRows: HTMLElement;
  settingsConnectionAdd: HTMLButtonElement;
  settingsConnectionNoDefault: HTMLButtonElement;
  settingsConnectionSave: HTMLButtonElement;
  settingsConnectionResult: HTMLElement;
  composerCheckpoints: HTMLElement;
  askCheckpoints: HTMLInputElement;
  recallInput: HTMLInputElement;
  recallStatus: HTMLElement;
  recallResults: HTMLElement;
  recallProject: HTMLSelectElement;
  dreams: HTMLElement;
  dreamsRun: HTMLButtonElement;
  dreamsStatus: HTMLElement;
  dreamsList: HTMLElement;
  newChat: HTMLButtonElement;
  newProject: HTMLButtonElement;
  projectForm: HTMLFormElement;
  projectName: HTMLInputElement;
  projectError: HTMLElement;
  menu: HTMLButtonElement;
  sidebarClose: HTMLButtonElement;
  agentBtn: HTMLButtonElement;
  agentBtnLabel: HTMLElement;
  title: HTMLElement;
  modelBtn: HTMLButtonElement;
  modelBtnLabel: HTMLElement;
  workspaceBtn: HTMLButtonElement;
  workspaceBtnLabel: HTMLElement;
  workspacePicker: HTMLElement;
  settingsBtn: HTMLButtonElement;
  devToggleBtn: HTMLButtonElement;
  devToggleLabel: HTMLElement;
  codeToggleBtn: HTMLButtonElement;
  chatShell: HTMLElement;
  devShell: HTMLElement;
  codeShell: HTMLElement;
  status: HTMLElement;
  statusText: HTMLElement;
  contextMeter: HTMLElement;
  contextBarFill: HTMLElement;
  contextMeterText: HTMLElement;
  scroller: HTMLElement;
  transcript: HTMLElement;
  working: HTMLElement;
  workingSpinner: HTMLElement;
  workingVerb: HTMLElement;
  jump: HTMLButtonElement;
  composerWarning: HTMLElement;
  composerWarningSettings: HTMLButtonElement;
  composer: HTMLFormElement;
  input: HTMLTextAreaElement;
  send: HTMLButtonElement;
  voiceMicrophone: HTMLButtonElement;
  voiceCancel: HTMLButtonElement;
  voiceStatus: HTMLElement;
  compactingStatus: HTMLElement;
  voicePreview: HTMLElement;
  voiceToast: HTMLElement;
  voiceMeter: HTMLElement;
  reviewPanel: HTMLButtonElement;
  attachBtn: HTMLButtonElement;
  attachInput: HTMLInputElement;
  investigateRun: HTMLButtonElement;
  zorpPanel: HTMLElement;
  zorpStatus: HTMLElement;
  zorpForm: HTMLFormElement;
  zorpPanelQuestion: HTMLElement;
  zorpMetric: HTMLInputElement;
  zorpThreshold: HTMLInputElement;
  zorpDirection: HTMLSelectElement;
  zorpRun: HTMLButtonElement;
  settingsPane: HTMLElement;
  settingsResizer: HTMLElement;
  settingsClose: HTMLButtonElement;
  agentsPane: HTMLElement;
  agentsResizer: HTMLElement;
  agentsClose: HTMLButtonElement;
  agentsHost: HTMLElement;
  settingsForm: HTMLFormElement;
  settingsPreset: HTMLSelectElement;
  settingsBaseUrl: HTMLInputElement;
  settingsBaseUrlSource: HTMLElement;
  settingsModelSelect: HTMLSelectElement;
  settingsModelText: HTMLInputElement;
  settingsModelSource: HTMLElement;
  settingsModelHint: HTMLElement;
  settingsDialRows: HTMLElement;
  settingsDialResult: HTMLElement;
  emojiBtn: HTMLButtonElement;
  settingsEmojiList: HTMLElement;
  settingsEmojiName: HTMLInputElement;
  settingsEmojiFile: HTMLInputElement;
  settingsEmojiAdd: HTMLButtonElement;
  settingsEmojiResult: HTMLElement;
  settingsRefreshModels: HTMLButtonElement;
  settingsApiKeyField: HTMLElement;
  settingsApiKey: HTMLInputElement;
  settingsApiKeySource: HTMLElement;
  settingsSpeechModel: HTMLInputElement;
  settingsSpeechModelSource: HTMLElement;
  settingsSpeechVoice: HTMLSelectElement;
  settingsSpeechVoiceSource: HTMLElement;
  settingsSpeechHint: HTMLElement;
  settingsSandbox: HTMLSelectElement;
  settingsSandboxSource: HTMLElement;
  settingsSandboxHint: HTMLElement;
  settingsTest: HTMLButtonElement;
  settingsSave: HTMLButtonElement;
  settingsResult: HTMLElement;
  onboardOverlay: HTMLElement;
  onboardClose: HTMLButtonElement;
  onboardStepWorkspace: HTMLElement;
  onboardWorkspace: HTMLElement;
  onboardWorkspaceSkip: HTMLButtonElement;
  onboardStepStart: HTMLElement;
  onboardSkip: HTMLButtonElement;
  onboardBegin: HTMLButtonElement;
  onboardStepProvider: HTMLElement;
  onboardProviders: HTMLElement;
  onboardProviderBack: HTMLButtonElement;
  onboardStepKey: HTMLElement;
  onboardKeyLead: HTMLElement;
  onboardKeyLink: HTMLAnchorElement;
  onboardKey: HTMLInputElement;
  onboardKeyResult: HTMLElement;
  onboardKeyBack: HTMLButtonElement;
  onboardKeyNext: HTMLButtonElement;
  onboardStepModel: HTMLElement;
  onboardModelLead: HTMLElement;
  onboardModels: HTMLElement;
  onboardModelNote: HTMLElement;
  onboardModelTextField: HTMLElement;
  onboardModelText: HTMLInputElement;
  onboardModelResult: HTMLElement;
  onboardModelBack: HTMLButtonElement;
  onboardModelNext: HTMLButtonElement;
  onboardStepDone: HTMLElement;
  onboardDoneLead: HTMLElement;
  onboardDoneResult: HTMLElement;
  onboardDoneBack: HTMLButtonElement;
  onboardFinish: HTMLButtonElement;
  artifactsBtn: HTMLButtonElement;
  filesMenu: HTMLElement;
  filesPopover: HTMLElement;
  artifacts: HTMLElement;
  artifactTitle: HTMLElement;
  artifactsClose: HTMLButtonElement;
  artifactsRefresh: HTMLButtonElement;
  artifactList: HTMLElement;
  artifactEmpty: HTMLElement;
  artifactDoc: HTMLElement;
  artifactFrame: HTMLIFrameElement;
  artifactPdf: HTMLIFrameElement;
  artifactImage: HTMLImageElement;
}

interface PendingApproval {
  settle(outcome: ApprovalOutcome): void;
}

const dom = collectElements();
/**
 * The open panel block, if any.
 *
 * One per page rather than one per panel: only one panel can run on a
 * session at a time, because a panel occupies the session exactly as a
 * turn does.
 */
const panelView = new PanelView(document, dom.transcript);
/**
 * The open Zorp mode block, if any. One per page, for the same reason
 * the panel's is: an attempt occupies the session exactly as a turn
 * does, so only one can be running.
 */
const zorpView = new ZorpModeView(document, dom.transcript, {
  stopAfter: () => void endAfterAttempt(),
  refresh: () => void showZorpLedger(),
});
/**
 * "Test this model", under the model form and on the last step of setup.
 * Both are clients of the one run the server allows (ADR 0168).
 */
const tryoutDeps: TryoutDeps = {
  fetch: fetchTryout,
  start: startTryout,
  cancel: cancelTryout,
  watch: watchTryout,
  copy: (text) =>
    navigator.clipboard
      ? navigator.clipboard.writeText(text)
      : Promise.reject(new Error("this browser offers no clipboard here")),
};
const settingsTryout = new TryoutView(
  document,
  document.getElementById("settings-tryout") as HTMLElement,
  tryoutDeps,
);
const onboardTryout = new TryoutView(
  document,
  document.getElementById("onboard-tryout") as HTMLElement,
  tryoutDeps,
);

/**
 * The "While you were away" card. One per page; it reads the local store and
 * opens a cited conversation the same way the recall results do.
 */
const dreamsView = new DreamsView(
  {
    section: dom.dreams,
    runButton: dom.dreamsRun,
    status: dom.dreamsStatus,
    list: dom.dreamsList,
  },
  (id) => {
    const known = sessions.find((session) => session.id === id);
    void openSession(known ?? { id, title: "", updated_at: "" });
    closeSidebar();
  },
);
/**
 * The two places a workspace gets picked: the first-run flow's first step,
 * and the overlay behind the top bar pill.
 *
 * Two instances of one class rather than one instance moved between hosts,
 * because each holds where it has browsed to and moving a node between
 * dialogs to save an object would be the fiddlier of the two.
 */
const onboardWorkspacePicker = new WorkspacePicker(
  document,
  dom.onboardWorkspace,
  (saved) => {
    applyWorkspace(saved);
    showOnboardStep("start");
  },
);
const workspacePicker = new WorkspacePicker(document, dom.workspacePicker, (saved) => {
  applyWorkspace(saved);
  closeWorkspacePicker();
});

const settingsPaneView = new SettingsPaneView(document, dom.settingsPane, {
  onClose: () => closeSettings(),
  onResetAll: async () => {
    await clearAllSessions();
    await deleteRecallIndex();
    await resetSettings();
    startNewChat();
    await refreshSessions();
    await refreshSettingsBadge();
    await loadSettingsIntoForm();
  },
  onClearSessions: async () => {
    await clearAllSessions();
    startNewChat();
    await refreshSessions();
  },
});

const agentsPaneView = new AgentsPaneView(document, dom.agentsHost, {
  onClose: () => closeAgentsPane(),
  onSelectAgent: async (name: string | null) => {
    if (sessionId) {
      await setSessionAgent(sessionId, name);
    }
    currentSessionAgent = name;
    agentsCache = null;
    updateAgentBadge(name);
  },
  getCurrentAgent: () => currentSessionAgent,
});

const voiceInput = createVoiceInput(
  {
    input: dom.input,
    microphone: dom.voiceMicrophone,
    cancel: dom.voiceCancel,
    status: dom.voiceStatus,
    preview: dom.voicePreview,
    toast: dom.voiceToast,
  },
  {
    wait: waitForVoiceModel,
    transcribe: transcribeVoice,
  },
  // The browser's own microphone and Web Audio.
  undefined,
  createVoiceMeter(dom.voiceMeter),
);

let sessionId: string | null = null;
let currentSessionAgent: string | null = null;
/**
 * The agents listing, fetched at most once per session for the dial's
 * "an agent's model wins" guard. Cleared when the active agent changes, so a
 * press reads a fresh model rather than refetching on every keystroke.
 */
let agentsCache: AgentListing | null = null;
let stream: EventStream | null = null;
let streamSessionId: string | null = null;
let catchUp: ZorpEvent[] | null = null;
let turnRunning = false;
/**
 * Whether the turn that is ending was stopped by hand.
 *
 * Set by the `stopped` event and read by `finishTurn`, which is the only
 * place that knows a pending approval card is about to be settled and needs to
 * say why. Cleared when the next turn starts.
 */
let turnStopped = false;
/** Set when this turn ended on an `error` frame, so the skill note is not
 * shown for a run that never got the chance to load it. Cleared per turn. */
let turnErrored = false;
let workingDepth = 0;
let lastSeq = -1;
let sessions: SessionSummary[] = [];
/**
 * How many messages the summary in flight covers.
 *
 * Carried on `compacting` and needed by the marker that `compacted` draws,
 * and the two are separate frames because one of them is the thing that
 * takes time.
 */
let compactingMessages = 0;
/** Every project, as the server last listed them. Refreshed with the sessions. */
let projects: ProjectSummary[] = [];
let activityGroup: ActivityGroup | null = null;
/**
 * The line for the call that has started and not yet reported. The agent
 * runs tools one at a time, so there is at most one. `name` is the server's
 * name for the call, and the `tool` event for it carries the same one,
 * which is how the result finds its line.
 */
let pendingTool: { name: string; node: HTMLElement } | null = null;
let spinnerTimer: number | null = null;
let spinnerFrame = 0;
const pendingApprovals = new Map<string, PendingApproval>();
/**
 * The checkpoint card on screen, if one is waiting.
 *
 * At most one: the run is parked on it, so there is nothing else for it to
 * be asking. Held separately from `pendingApprovals` because the two are
 * different questions with different consequences, and settling one as the
 * other would tell somebody they killed a track when they denied a shell
 * command.
 */
let pendingCheckpoint: { settle(outcome: CheckpointOutcome): void } | null = null;
const approvalMode: AutoApproveView = autoApproveView(document);
const searchIndicator: SearchIndicatorView = searchIndicatorView(document);
const speechPlayer = new SpeechPlayer();
const sandboxIndicator: SandboxIndicatorView = sandboxIndicatorView(document);
const skills: SkillsView = skillsView(document);
/**
 * The installed skills, cached for the composer's `/` picker (#252).
 *
 * Every installed skill, the same listing the toolbar pill shows, held so
 * the picker and the leading-token check do not each refetch; populated at
 * startup and refreshed whenever the pill fetches. Whether the model is
 * actually offered a given skill is left to the "did not load" line rather
 * than filtered here, which is the picker the spec asks for. Names only ever
 * reach the model as a `skill` field the server rechecks; a body never
 * travels through here.
 */
let installedSkills: SkillSummary[] = [];
/** The `/` query that was dismissed with Escape, kept closed until it changes. */
let slashDismissedQuery: string | null = null;
/** The skill the current turn was sent with, for the "did not load" note. */
let turnSkill: string | null = null;
/**
 * Whether the `skill` tool fired this turn. The spec derives the "did not
 * load" note from the turn's tool events, and the event carries the tool
 * name (`skill`) but not which skill it loaded, so this records that a skill
 * loaded at all: a turn that named a skill and made no `skill` call did not
 * load it. The uncovered case is the model loading a different skill than
 * the one named, which is conservative (no false "did not load" alarm).
 */
let turnSkillLoaded = false;
const queue: QueueView = queueView(document);
/** Messages typed while a turn was running, oldest first. */
// `sent` is set once the entry has been posted into the running turn. It
// stays in the queue until the stream says the turn took it.
// `files` go only with a message that starts a turn. One sent into a running
// turn is text, so an entry with files waits for the turn to end.
const messageQueue: { text: string; sent: boolean; files: File[] }[] = [];
const attachments = new PendingAttachments(document, URL);
/**
 * Whether this session has stood its approvals down.
 *
 * A cache of the server's answer, never a decision of its own. It is set from
 * a server response and from nowhere else, so the pill cannot claim a state
 * the server does not hold. The one moment it leads is between the user asking
 * for the mode and a session existing to hold it, and the request is sent the
 * instant one does.
 */
let autoApprove = true;
/** The last settings the server reported. Null until the first successful
 * `GET /api/settings`, which happens once the server is known reachable. */
let currentSettings: Settings | null = null;
/**
 * The last capabilities the server reported. Drives several things: the
 * per-answer feedback controls appear only when RL Studio is present, the
 * Settings voice picker lists the speech model's voices, and the settings
 * dialog warns when a chosen sandbox mode cannot actually run. `null` until
 * the first `GET /api/capabilities` answers.
 */
let currentCapabilities: Capabilities | null = null;
/** The most recent user message, so a work-log entry can record the prompt
 * its answer replied to. Verbatim, exactly what the person typed. */
let lastUserText = "";
/**
 * The directory the server says it is working in. Null until the first
 * successful `GET /api/workspace`, and null again if the server ever says
 * there is none.
 */
let currentWorkspace: Workspace | null = null;
/**
 * Where the pane widths and the collapsed flag are kept, or null if nowhere,
 * and the two handles once they exist.
 *
 * Up here rather than beside `wireLayout`, and that is not tidiness. `start()`
 * is called partway down this file, so anything declared below it is still
 * uninitialised while the wiring runs: the bundler turns a top-level `let`
 * into a `var`, and a `var` initialiser that runs after the wiring quietly
 * puts the resizers back to null. The first version of this shipped that way
 * and the two handles could not see each other's width, so neither knew how
 * much room was left for the conversation.
 */
const layoutStorage = layoutStore();
let sidebarResizer: PaneResizer | null = null;
let artifactsResizer: PaneResizer | null = null;
let settingsResizer: PaneResizer | null = null;
let agentsResizer: PaneResizer | null = null;

start();

function start(): void {
  wireComposer();
  wireSpeedDial();
  wireLayout();
  wireSidebar();
  wireSkills();
  wireRecall();
  wireScroller();
  wireSettings();
  wireWorkspace();
  wireAgents();
  wireDeveloperMode();
  wireCodeView();
  wireOnboarding();
  wireArtifacts();
  wireApprovalMode();
  wireReadAloud();
  wireZorpMode();
  wireCustomEmoji();
  paintApprovalMode();
  showEmptyState();
  setStatus("idle", "idle");
  void connectOrExplain();
  // Load the custom emoji listing so the renderer and picker know the names.
  void refreshCustomEmoji();
}

/** Wire the settings pane's custom emoji section. */
function wireCustomEmoji(): void {
  dom.settingsEmojiAdd?.addEventListener("click", () => void addCustomEmojiFromForm());
}

function renderCustomEmojiSettings(): void {
  if (!dom.settingsEmojiList) {
    return;
  }
  dom.settingsEmojiList.replaceChildren();
  if (customEmoji.length === 0) {
    const empty = document.createElement("p");
    empty.className = "settings-hint";
    empty.textContent = "No custom emoji yet. Add one below, or copy a file into the emoji directory.";
    dom.settingsEmojiList.append(empty);
    return;
  }
  for (const entry of customEmoji) {
    const row = document.createElement("div");
    row.className = "emoji-settings-row";
    const img = document.createElement("img");
    img.className = "custom-emoji";
    img.src = emojiUrl(entry.name);
    img.alt = `:${entry.name}:`;
    const name = document.createElement("span");
    name.className = "emoji-settings-name";
    name.textContent = `:${entry.name}:`;
    const remove = document.createElement("button");
    remove.type = "button";
    remove.className = "emoji-settings-remove";
    remove.textContent = "Remove";
    remove.addEventListener("click", () => void removeCustomEmoji(entry.name));
    row.append(img, name, remove);
    dom.settingsEmojiList.append(row);
  }
}

async function addCustomEmojiFromForm(): Promise<void> {
  if (!dom.settingsEmojiName || !dom.settingsEmojiFile) {
    return;
  }
  const name = dom.settingsEmojiName.value.trim().toLowerCase();
  const file = dom.settingsEmojiFile.files?.[0] ?? null;
  if (!name || !file) {
    setEmojiResult("A name and a file are both needed.", "fail");
    return;
  }
  try {
    await addEmoji(name, file);
    dom.settingsEmojiName.value = "";
    dom.settingsEmojiFile.value = "";
    setEmojiResult(`Added :${name}:`, "ok");
    await refreshCustomEmoji();
  } catch (error) {
    setEmojiResult(describeError(error), "fail");
  }
}

async function removeCustomEmoji(name: string): Promise<void> {
  try {
    await deleteEmoji(name);
    setEmojiResult(`Removed :${name}:`, "ok");
    await refreshCustomEmoji();
  } catch (error) {
    setEmojiResult(describeError(error), "fail");
  }
}

function setEmojiResult(text: string, state: "ok" | "fail"): void {
  if (!dom.settingsEmojiResult) {
    return;
  }
  dom.settingsEmojiResult.textContent = text;
  dom.settingsEmojiResult.dataset.state = state;
}

/** Check there is a zorp server before offering a composer.
 *
 * Without this the UI looks ready when nothing is behind it: served as static
 * files the base URL is the page's own origin, so a file server answers, the
 * badge reads connected, and the first message comes back as that server's
 * HTML error page. Someone arriving from a link deserves to be told what to
 * run, not to type into a box that goes nowhere.
 */
async function connectOrExplain(): Promise<void> {
  if (await serverIsReachable()) {
    setStatus("idle", "idle");
    void refreshSessions().then(restoreSessionFromUrl);
    // Before the settings read, because that read is what decides whether to
    // open the first-run flow and the flow's first step is the workspace.
    // `refreshWorkspace` swallows its own failures, so this always gets
    // there.
    void refreshWorkspace().then(refreshSettingsBadge);
    void refreshCapabilities();
    void refreshRecallStatus();
    dom.input.focus();
    return;
  }
  setStatus("idle", "no server");
  showServerMissing();
}

/** Open whatever conversation the URL names, on load and on back/forward.
 *
 * Called after the session list has been read, so a stale link names a
 * session that is simply not in the list and falls through to a new chat
 * rather than to an error card. A link to a deleted conversation is a
 * normal thing to click, not a fault.
 */
function restoreSessionFromUrl(): void {
  const wanted = sessionFromSearch(window.location.search);
  if (wanted === sessionId) {
    return;
  }
  if (wanted === null) {
    startNewChat();
    return;
  }
  const session = sessions.find((candidate) => candidate.id === wanted);
  if (!session) {
    startNewChat();
    return;
  }
  void openSession(session);
}

/** Back and forward move between conversations.
 *
 * Without this the URL changes and the page does not, which is a worse
 * bug than the one the URL was added to fix: the address bar would be
 * telling you about a conversation you are not looking at.
 */
window.addEventListener("popstate", () => {
  restoreSessionFromUrl();
});

function showServerMissing(): void {
  dom.transcript.replaceChildren();
  const card = el("div", "card card-error");
  const head = el("div", "card-head");
  head.append(glyph("alert"), textNode("span", "card-title", "No zorp server here"));

  const body = el("div", "card-body");
  const lead = el("p");
  lead.textContent =
    "This page is the interface. The agent itself runs on your machine, so " +
    "that nothing you do here leaves it. Start it and reload.";

  const code = el("pre", "card-code");
  code.textContent =
    "curl -fsSL https://raw.githubusercontent.com/aviskaar/zorp/main/install.sh | bash\n" +
    "zorp-web";

  const tail = el("p");
  tail.textContent =
    "By default the server listens on http://127.0.0.1:7777. If it runs " +
    "somewhere else, set window.ZORP_API_BASE in index.html.";

  body.append(lead, code, tail);
  card.append(head, body);
  dom.transcript.append(card);

  dom.input.disabled = true;
  dom.input.placeholder = "Start zorp-web on your machine, then reload";
}

/* ------------------------------------------------------------------ */
/* wiring                                                              */
/* ------------------------------------------------------------------ */

function collectElements(): Elements {
  const byId = <T extends HTMLElement>(id: string): T => {
    const node = document.getElementById(id);
    if (!node) {
      throw new Error(`index.html is missing #${id}`);
    }
    return node as T;
  };
  return {
    app: byId("app"),
    scrim: byId("scrim"),
    sidebar: byId("sidebar"),
    sidebarResizer: byId("sidebar-resizer"),
    artifactsResizer: byId("artifacts-resizer"),
    sessionList: byId("session-list"),
    recall: byId("recall"),
    composerMemory: byId("composer-memory"),
    useMemory: byId<HTMLInputElement>("use-memory"),
    composerConnection: byId<HTMLElement>("composer-connection"),
    connectionSelect: byId<HTMLSelectElement>("connection-select"),
    settingsConnectionRows: byId<HTMLElement>("settings-connection-rows"),
    settingsConnectionAdd: byId<HTMLButtonElement>("settings-connection-add"),
    settingsConnectionNoDefault: byId<HTMLButtonElement>("settings-connection-nodefault"),
    settingsConnectionSave: byId<HTMLButtonElement>("settings-connection-save"),
    settingsConnectionResult: byId<HTMLElement>("settings-connection-result"),
    composerCheckpoints: byId("composer-checkpoints"),
    askCheckpoints: byId<HTMLInputElement>("ask-checkpoints"),
    recallInput: byId("recall-input"),
    recallStatus: byId("recall-status"),
    recallResults: byId("recall-results"),
    recallProject: byId<HTMLSelectElement>("recall-project"),
    dreams: byId("dreams"),
    dreamsRun: byId<HTMLButtonElement>("dreams-run"),
    dreamsStatus: byId("dreams-status"),
    dreamsList: byId("dreams-list"),
    newChat: byId<HTMLButtonElement>("new-chat"),
    newProject: byId<HTMLButtonElement>("new-project"),
    projectForm: byId<HTMLFormElement>("project-form"),
    projectName: byId<HTMLInputElement>("project-name"),
    projectError: byId("project-error"),
    menu: byId<HTMLButtonElement>("menu"),
    sidebarClose: byId<HTMLButtonElement>("sidebar-close"),
    agentBtn: byId<HTMLButtonElement>("agent-btn"),
    agentBtnLabel: byId("agent-btn-label"),
    title: byId("session-title"),
    modelBtn: byId<HTMLButtonElement>("model-btn"),
    modelBtnLabel: byId("model-btn-label"),
    workspaceBtn: byId<HTMLButtonElement>("workspace-btn"),
    workspaceBtnLabel: byId("workspace-btn-label"),
    workspacePicker: byId("workspace-picker"),
    settingsBtn: byId<HTMLButtonElement>("settings-btn"),
    devToggleBtn: byId<HTMLButtonElement>("dev-toggle-btn"),
    devToggleLabel: byId("dev-toggle-label"),
    codeToggleBtn: byId<HTMLButtonElement>("code-toggle-btn"),
    chatShell: byId("chat-shell"),
    devShell: byId("dev-shell"),
    codeShell: byId("code-shell"),
    status: byId("status"),
    statusText: byId("status-text"),
    contextMeter: byId("context-meter"),
    contextBarFill: byId("context-bar-fill"),
    contextMeterText: byId("context-meter-text"),
    scroller: byId("scroller"),
    transcript: byId("transcript"),
    working: byId("working"),
    workingSpinner: byId("working-spinner"),
    workingVerb: byId("working-verb"),
    jump: byId<HTMLButtonElement>("jump"),
    attachBtn: byId<HTMLButtonElement>("attach-btn"),
    attachInput: byId<HTMLInputElement>("attach-input"),
    reviewPanel: byId<HTMLButtonElement>("review-panel"),
    investigateRun: byId<HTMLButtonElement>("investigate-run"),
    zorpPanel: byId<HTMLElement>("zorp-panel"),
    zorpStatus: byId("zorp-status"),
    zorpForm: byId<HTMLFormElement>("zorp-form"),
    zorpPanelQuestion: byId("zorp-panel-question"),
    zorpMetric: byId<HTMLInputElement>("zorp-metric"),
    zorpThreshold: byId<HTMLInputElement>("zorp-threshold"),
    zorpDirection: byId<HTMLSelectElement>("zorp-direction"),
    zorpRun: byId<HTMLButtonElement>("zorp-run"),
    composerWarning: byId("composer-warning"),
    composerWarningSettings: byId<HTMLButtonElement>("composer-warning-settings"),
    composer: byId<HTMLFormElement>("composer"),
    input: byId<HTMLTextAreaElement>("input"),
    send: byId<HTMLButtonElement>("send"),
    voiceMicrophone: byId<HTMLButtonElement>("voice-mic"),
    voiceCancel: byId<HTMLButtonElement>("voice-cancel"),
    voiceStatus: byId("voice-status"),
    compactingStatus: byId("compacting-status"),
    voicePreview: byId("voice-preview"),
    voiceToast: byId("voice-toast"),
    voiceMeter: byId("voice-meter"),
    settingsPane: byId("settings-pane"),
    settingsResizer: byId("settings-resizer"),
    settingsClose: byId<HTMLButtonElement>("settings-close"),
    agentsPane: byId("agents-pane"),
    agentsResizer: byId("agents-resizer"),
    agentsClose: byId<HTMLButtonElement>("agents-close"),
    agentsHost: byId("agents-host"),
    settingsForm: byId<HTMLFormElement>("settings-form"),
    settingsPreset: byId<HTMLSelectElement>("settings-preset"),
    settingsBaseUrl: byId<HTMLInputElement>("settings-base-url"),
    settingsBaseUrlSource: byId("settings-base-url-source"),
    settingsModelSelect: byId<HTMLSelectElement>("settings-model"),
    settingsModelText: byId<HTMLInputElement>("settings-model-text"),
    settingsModelSource: byId("settings-model-source"),
    settingsModelHint: byId("settings-model-hint"),
    settingsDialRows: byId("settings-dial-rows"),
    settingsDialResult: byId("settings-dial-result"),
    emojiBtn: byId<HTMLButtonElement>("emoji-btn"),
    settingsEmojiList: byId("settings-emoji-list"),
    settingsEmojiName: byId<HTMLInputElement>("settings-emoji-name"),
    settingsEmojiFile: byId<HTMLInputElement>("settings-emoji-file"),
    settingsEmojiAdd: byId<HTMLButtonElement>("settings-emoji-add"),
    settingsEmojiResult: byId("settings-emoji-result"),
    settingsRefreshModels: byId<HTMLButtonElement>("settings-refresh-models"),
    settingsApiKeyField: byId("settings-api-key-field"),
    settingsApiKey: byId<HTMLInputElement>("settings-api-key"),
    settingsApiKeySource: byId("settings-api-key-source"),
    settingsSpeechModel: byId<HTMLInputElement>("settings-speech-model"),
    settingsSpeechModelSource: byId("settings-speech-model-source"),
    settingsSpeechVoice: byId<HTMLSelectElement>("settings-speech-voice"),
    settingsSpeechVoiceSource: byId("settings-speech-voice-source"),
    settingsSpeechHint: byId("settings-speech-hint"),
    settingsSandbox: byId<HTMLSelectElement>("settings-sandbox"),
    settingsSandboxSource: byId("settings-sandbox-source"),
    settingsSandboxHint: byId("settings-sandbox-hint"),
    settingsTest: byId<HTMLButtonElement>("settings-test"),
    settingsSave: byId<HTMLButtonElement>("settings-save"),
    onboardOverlay: byId("onboard-overlay"),
    onboardClose: byId<HTMLButtonElement>("onboard-close"),
    onboardStepWorkspace: byId("onboard-step-workspace"),
    onboardWorkspace: byId("onboard-workspace"),
    onboardWorkspaceSkip: byId<HTMLButtonElement>("onboard-workspace-skip"),
    onboardStepStart: byId("onboard-step-start"),
    onboardSkip: byId<HTMLButtonElement>("onboard-skip"),
    onboardBegin: byId<HTMLButtonElement>("onboard-begin"),
    onboardStepProvider: byId("onboard-step-provider"),
    onboardProviders: byId("onboard-providers"),
    onboardProviderBack: byId<HTMLButtonElement>("onboard-provider-back"),
    onboardStepKey: byId("onboard-step-key"),
    onboardKeyLead: byId("onboard-key-lead"),
    onboardKeyLink: byId<HTMLAnchorElement>("onboard-key-link"),
    onboardKey: byId<HTMLInputElement>("onboard-key"),
    onboardKeyResult: byId("onboard-key-result"),
    onboardKeyBack: byId<HTMLButtonElement>("onboard-key-back"),
    onboardKeyNext: byId<HTMLButtonElement>("onboard-key-next"),
    onboardStepModel: byId("onboard-step-model"),
    onboardModelLead: byId("onboard-model-lead"),
    onboardModels: byId("onboard-models"),
    onboardModelNote: byId("onboard-model-note"),
    onboardModelTextField: byId("onboard-model-text-field"),
    onboardModelText: byId<HTMLInputElement>("onboard-model-text"),
    onboardModelResult: byId("onboard-model-result"),
    onboardModelBack: byId<HTMLButtonElement>("onboard-model-back"),
    onboardModelNext: byId<HTMLButtonElement>("onboard-model-next"),
    onboardStepDone: byId("onboard-step-done"),
    onboardDoneLead: byId("onboard-done-lead"),
    onboardDoneResult: byId("onboard-done-result"),
    onboardDoneBack: byId<HTMLButtonElement>("onboard-done-back"),
    onboardFinish: byId<HTMLButtonElement>("onboard-finish"),
    artifactsBtn: byId<HTMLButtonElement>("artifacts-btn"),
    filesMenu: byId<HTMLElement>("files-menu"),
    filesPopover: byId<HTMLElement>("files-popover"),
    artifacts: byId<HTMLElement>("artifacts"),
    artifactTitle: byId<HTMLElement>("artifact-title"),
    artifactsClose: byId<HTMLButtonElement>("artifacts-close"),
    artifactsRefresh: byId<HTMLButtonElement>("artifacts-refresh"),
    artifactList: byId<HTMLElement>("artifact-list"),
    artifactEmpty: byId<HTMLElement>("artifact-empty"),
    artifactDoc: byId<HTMLElement>("artifact-doc"),
    artifactFrame: byId<HTMLIFrameElement>("artifact-frame"),
    artifactPdf: byId<HTMLIFrameElement>("artifact-pdf"),
    artifactImage: byId<HTMLImageElement>("artifact-image"),
    settingsResult: byId("settings-result"),
  };
}

/**
 * The one global chord layer (#242): Control+Alt+digit switches to the model
 * parked in that speed-dial slot, from anywhere on the page, the composer
 * included. It is suppressed only while focus is in the settings pane, where
 * a digit is being typed into a slot's own fields. `preventDefault` stops
 * Option+digit from also typing a character on a Mac.
 */
function wireSpeedDial(): void {
  document.addEventListener("keydown", (event) => {
    const inSettings =
      !dom.settingsPane.hidden && dom.settingsPane.contains(document.activeElement);
    const slot = slotFromChord(event, inSettings);
    if (slot === null) {
      return;
    }
    event.preventDefault();
    void pressDial(slot);
  });
}

function wireComposer(): void {
  dom.composer.addEventListener("submit", (event) => {
    event.preventDefault();
    void submitMessage();
  });

  // The stop lives on the button's own click, not on the form's submit, and
  // the difference matters. Enter in the textarea submits the form, and Enter
  // is a key people lean on: routing the stop through submit would mean a
  // stray Enter during a run killed it. Preventing the default on a submit
  // button's click is what stops the form from submitting underneath this.
  dom.send.addEventListener("click", (event) => {
    if (!turnRunning) {
      return;
    }
    event.preventDefault();
    void stopRunningTurn();
  });

  // Both are in the agents pane, which closes so the run is in view.
  dom.reviewPanel.addEventListener("click", () => {
    closeAgentsPane();
    void submitPanel();
  });

  dom.investigateRun.addEventListener("click", () => {
    closeAgentsPane();
    void submitInvestigate(dom.input.value.trim(), null);
  });

  wireAttachments();

  // The `/` skill picker (#252). Its element lives in the composer box,
  // positioned above the textarea by the stylesheet. The menu names skills
  // and never carries a body; picking one writes `/name ` into the composer
  // as plain text.
  slashMenu = new SlashMenu(document, dom.input);
  (dom.input.parentElement ?? dom.input).append(slashMenu.element());

  // Emoji autocomplete (#243): typing `:` and two or more characters opens a
  // list. Its element lives beside the slash menu in the composer box.
  emojiComplete = new EmojiComplete(document, dom.input);
  (dom.input.parentElement ?? dom.input).append(emojiComplete.element());

  // The emoji picker button and its popover. Clicking a cell inserts at the
  // caret; the popover stays open so several can be inserted.
  emojiPicker = new EmojiPicker(document);
  emojiPicker.setCustom(customEmoji);
  (dom.input.parentElement ?? dom.input).append(emojiPicker.element());
  if (dom.emojiBtn) {
    dom.emojiBtn.addEventListener("click", () => {
      slashMenu?.close();
      emojiComplete?.close();
      emojiPicker?.toggle((text) => insertAtCaret(text));
    });
  }
  // The picker closes on a click outside it (not on the button, whose own
  // handler toggles) and on Escape, so it is not a popover that can only be
  // dismissed by the control that opened it.
  document.addEventListener("click", (event) => {
    if (!emojiPicker?.isOpen) {
      return;
    }
    const target = event.target as Node | null;
    if (emojiPicker.element().contains(target) || dom.emojiBtn.contains(target)) {
      return;
    }
    emojiPicker.close();
  });
  document.addEventListener("keydown", (event) => {
    if (event.key === "Escape" && emojiPicker?.isOpen) {
      emojiPicker.close();
    }
  });

  // This keydown is added before the Enter-sends one below, so while the
  // menu is open it handles the navigation keys first and stops the send.
  dom.input.addEventListener("keydown", (event) => {
    if (!slashMenu || !slashMenu.open || event.isComposing) {
      return;
    }
    // While the menu owns a key, take it from document-level handlers too
    // (voice stops recording on Escape, for one), so navigating the picker
    // does not fire them. stopImmediatePropagation also blocks the
    // Enter-sends handler added right below.
    switch (event.key) {
      case "ArrowDown":
        event.preventDefault();
        event.stopImmediatePropagation();
        slashMenu.move(1);
        break;
      case "ArrowUp":
        event.preventDefault();
        event.stopImmediatePropagation();
        slashMenu.move(-1);
        break;
      case "Enter":
      case "Tab":
        // Take the key: Enter would otherwise send, Tab would move focus.
        event.preventDefault();
        event.stopImmediatePropagation();
        slashMenu.pick();
        break;
      case "Escape": {
        event.preventDefault();
        event.stopImmediatePropagation();
        // Remember which query was dismissed so the keyup that follows does
        // not reopen the same menu.
        const caret = dom.input.selectionStart ?? dom.input.value.length;
        slashDismissedQuery = slashQuery(dom.input.value, caret);
        slashMenu.close();
        break;
      }
      default:
        break;
    }
  });

  // The emoji autocomplete owns the same navigation keys while it is open.
  // Added after the slash handler and before the Enter-sends one, so a key it
  // takes never reaches the send. The two never open together: the slash menu
  // is only the leading `/token`, the emoji list only a `:token` after
  // whitespace.
  dom.input.addEventListener("keydown", (event) => {
    if (!emojiComplete || !emojiComplete.open || event.isComposing) {
      return;
    }
    switch (event.key) {
      case "ArrowDown":
        event.preventDefault();
        event.stopImmediatePropagation();
        emojiComplete.move(1);
        break;
      case "ArrowUp":
        event.preventDefault();
        event.stopImmediatePropagation();
        emojiComplete.move(-1);
        break;
      case "Enter":
      case "Tab":
        event.preventDefault();
        event.stopImmediatePropagation();
        emojiComplete.pick();
        break;
      case "Escape": {
        event.preventDefault();
        event.stopImmediatePropagation();
        const caret = dom.input.selectionStart ?? dom.input.value.length;
        emojiDismissed = emojiQuery(dom.input.value, caret)?.query ?? null;
        emojiComplete.close();
        break;
      }
      default:
        break;
    }
  });

  dom.input.addEventListener("keydown", (event) => {
    // Enter sends. Shift+Enter is a newline. An open IME composition owns the
    // key and must be left alone.
    if (event.key !== "Enter" || event.shiftKey || event.isComposing) {
      return;
    }
    event.preventDefault();
    // Control+Enter (Command+Enter on a Mac) while a turn runs sends what is
    // typed, and everything already queued, into that turn. With no turn
    // running there is nothing to steer and it is a plain send.
    const steer = (event.ctrlKey || event.metaKey) && turnRunning;
    void submitMessage().then(() => (steer ? steerQueued() : undefined));
  });

  dom.input.addEventListener("input", () => {
    autoGrowInput();
    refreshSlashMenu();
    refreshEmojiComplete();
  });
  // Moving the caret with the keyboard or mouse can open or close a menu
  // without changing the text, so recompute on selection changes too.
  dom.input.addEventListener("keyup", () => {
    refreshSlashMenu();
    refreshEmojiComplete();
  });
  dom.input.addEventListener("click", () => {
    refreshSlashMenu();
    refreshEmojiComplete();
  });
  dom.input.addEventListener("blur", () => {
    // Leaving the field forgets an Escape dismissal, so coming back to the
    // same token reopens the picker rather than finding it stuck closed.
    slashDismissedQuery = null;
    emojiDismissed = null;
    slashMenu?.close();
    emojiComplete?.close();
  });
  autoGrowInput();
}

/**
 * Fetch the custom emoji listing and hand it to the renderer and the picker.
 * The renderer draws a `:name:` as an image only for a name in here, so this
 * is what makes custom emoji appear; the listing carries no body. Best effort:
 * a failure leaves the set empty, which renders every `:name:` as literal text.
 */
async function refreshCustomEmoji(): Promise<void> {
  try {
    customEmoji = await fetchEmoji();
  } catch {
    customEmoji = [];
  }
  setCustomEmoji(customEmoji.map((c) => c.name));
  emojiPicker?.setCustom(customEmoji);
  renderCustomEmojiSettings();
}

/** Insert `text` at the composer's caret, replacing any selection. */
function insertAtCaret(text: string): void {
  const start = dom.input.selectionStart ?? dom.input.value.length;
  const end = dom.input.selectionEnd ?? start;
  const value = dom.input.value;
  dom.input.value = value.slice(0, start) + text + value.slice(end);
  const caret = start + text.length;
  dom.input.setSelectionRange(caret, caret);
  dom.input.focus();
  autoGrowInput();
}

/**
 * Open, update or close the emoji autocomplete from the caret. Mirrors
 * `refreshSlashMenu`: the token under the caret decides, an Escape dismissal
 * of the same query keeps it closed, and the matches include custom emoji.
 */
function refreshEmojiComplete(): void {
  if (!emojiComplete) {
    return;
  }
  const caret = dom.input.selectionStart ?? dom.input.value.length;
  const found = emojiQuery(dom.input.value, caret);
  if (!found) {
    emojiComplete.close();
    emojiDismissed = null;
    return;
  }
  if (found.query === emojiDismissed) {
    return;
  }
  emojiDismissed = null;
  const names = customEmoji.map((c) => c.name);
  const matches = matchEmoji(found.query, names);
  emojiComplete.show(matches, (match: EmojiMatch) => {
    const at = dom.input.selectionStart ?? dom.input.value.length;
    const next = applyEmojiPick(dom.input.value, found.start, at, match.insert);
    dom.input.value = next.text;
    dom.input.setSelectionRange(next.caret, next.caret);
    dom.input.focus();
    autoGrowInput();
  });
}

/** The composer's slash picker, created in `wireComposer`. */
let slashMenu: SlashMenu | null = null;
/** The composer's emoji autocomplete and picker, created in `wireComposer`. */
let emojiComplete: EmojiComplete | null = null;
let emojiPicker: EmojiPicker | null = null;
/** The emoji query an Escape dismissed, so a keyup does not reopen it. */
let emojiDismissed: string | null = null;
/** The custom emoji the server has listed. Set by `refreshCustomEmoji`. */
let customEmoji: CustomEmoji[] = [];

/**
 * Open, filter, or close the `/` picker from the composer's current text and
 * caret. The menu opens only for a `/` at the start of a line (see
 * `slashQuery`); picking rewrites the token to `/name ` as plain text.
 */
function refreshSlashMenu(): void {
  if (!slashMenu) {
    return;
  }
  const caret = dom.input.selectionStart ?? dom.input.value.length;
  const query = slashQuery(dom.input.value, caret);
  if (query === null) {
    slashDismissedQuery = null;
    slashMenu.close();
    return;
  }
  // Escape dismissed this exact query; keep it closed until the text or
  // caret moves it to a different one, or Escape would be undone on keyup.
  if (query === slashDismissedQuery) {
    slashMenu.close();
    return;
  }
  slashDismissedQuery = null;
  slashMenu.show(filterSkills(query, installedSkills), (name) => {
    const at = dom.input.selectionStart ?? dom.input.value.length;
    const next = applyPick(dom.input.value, at, name);
    dom.input.value = next.text;
    dom.input.setSelectionRange(next.caret, next.caret);
    autoGrowInput();
    dom.input.focus();
  });
}

function wireSidebar(): void {
  dom.newChat.addEventListener("click", () => {
    startNewChat();
    closeSidebar();
    dom.input.focus();
  });
  dom.menu.addEventListener("click", showSidebar);
  dom.sidebarClose.addEventListener("click", hideSidebar);
  dom.scrim.addEventListener("click", closeSidebar);
  wireProjects();
}

/**
 * Making a project, and backing out of making one.
 *
 * The form is revealed rather than always drawn, because most of the time
 * nobody is making a project and the sidebar is a list of conversations.
 * Enter submits and Escape puts it away, which is what a one-field form on
 * a page is expected to do.
 */
function wireProjects(): void {
  const hideForm = () => {
    dom.projectForm.hidden = true;
    dom.projectName.value = "";
    dom.projectError.textContent = "";
  };

  dom.newProject.addEventListener("click", () => {
    const opening = dom.projectForm.hidden;
    dom.projectForm.hidden = !opening;
    if (opening) {
      dom.projectName.focus();
    } else {
      hideForm();
    }
  });

  dom.projectName.addEventListener("keydown", (event) => {
    if (event.key === "Escape") {
      event.preventDefault();
      hideForm();
      dom.newProject.focus();
    }
  });

  dom.projectForm.addEventListener("submit", (event) => {
    event.preventDefault();
    const name = dom.projectName.value.trim();
    if (!name) {
      dom.projectError.textContent = "A project needs a name.";
      return;
    }
    void (async () => {
      try {
        await createProject(name);
      } catch (error) {
        // The server's own words: it is the one that decides what a name
        // has to survive, and it says which rule this one broke.
        dom.projectError.textContent = describeError(error);
        return;
      }
      hideForm();
      await refreshSessions();
    })();
  });
}

function wireScroller(): void {
  dom.scroller.addEventListener("scroll", () => {
    dom.jump.hidden = isNearBottom();
  });
  dom.jump.addEventListener("click", () => {
    dom.scroller.scrollTop = dom.scroller.scrollHeight;
    dom.jump.hidden = true;
  });
}

function wireSettings(): void {
  dom.settingsBtn.addEventListener("click", () => {
    if (dom.settingsPane.hidden) {
      void openSettings();
    } else {
      closeSettings();
    }
  });
  dom.modelBtn.addEventListener("click", () => {
    if (dom.settingsPane.hidden) {
      void openSettings("model");
    } else {
      closeSettings();
    }
  });
  dom.composerWarningSettings.addEventListener("click", () => void openSettings("model"));
  dom.settingsClose.addEventListener("click", closeSettings);
  document.addEventListener("keydown", (event) => {
    if (event.key === "Escape" && !dom.settingsPane.hidden) {
      closeSettings();
      dom.settingsBtn.focus();
    }
  });
  dom.settingsPreset.addEventListener("change", () => applyPreset(dom.settingsPreset.value));
  // Takes effect on the next message; the conversation so far goes with it.
  dom.connectionSelect.addEventListener("change", () => {
    sessionConnection = dom.connectionSelect.value || null;
    sessionConnectionModel = null;
  });
  dom.settingsConnectionAdd.addEventListener("click", () => {
    const id = connectionSlug("connection", connectionDraft.map((c) => c.id));
    connectionDraft.push({ id, label: null, provider: "openai", base_url: "http://localhost:11434/v1", model: null });
    renderConnections();
  });
  dom.settingsConnectionNoDefault.addEventListener("click", () => {
    connectionDraftDefault = null;
    renderConnections();
  });
  dom.settingsConnectionSave.addEventListener("click", () => void saveConnections());
  dom.settingsBaseUrl.addEventListener("change", () => void refreshModelOptions());
  dom.settingsRefreshModels.addEventListener("click", () => void refreshModelOptions());
  dom.settingsTest.addEventListener("click", () => void runConnectionTest());
  dom.settingsForm.addEventListener("submit", (event) => {
    event.preventDefault();
    void saveSettings();
  });
}

function wireAgents(): void {
  dom.agentBtn.addEventListener("click", () => {
    if (dom.agentsPane.hidden) {
      void openAgentsPane();
    } else {
      closeAgentsPane();
    }
  });
  dom.agentsClose.addEventListener("click", closeAgentsPane);
  document.addEventListener("keydown", (event) => {
    if (event.key === "Escape" && !dom.agentsPane.hidden) {
      closeAgentsPane();
      dom.agentBtn.focus();
    }
  });
}

/**
 * The workspace pill.
 *
 * Buttons only, like the settings wiring above. Nothing here starts a turn.
 */
function wireWorkspace(): void {
  dom.workspaceBtn.addEventListener("click", () => {
    if (dom.settingsPane.hidden) {
      void openWorkspacePicker();
    } else {
      closeSettings();
    }
  });
}

let devModeView: DeveloperModeView | null = null;
let currentMode: "agent" | "dev" | "code" = "agent";

/**
 * The Code view (#365). Read only: it starts nothing on open, and the only
 * thing that indexes is its own Index button.
 */
let codeView: CodeView | null = null;
const codeApi: CodeApi = {
  startCodeIndex,
  getCodeIndexStatus,
  getCodeFiles,
  getCodeFile,
  getCodeSymbols,
  getCodeLinks,
  getCodeImpact,
  getCodeDiagramMentions,
  getExplainTarget,
  explainSymbol,
  startCodeSearchIndex,
  getCodeSearchStatus,
  searchCode,
};

function showCodeView(): void {
  currentMode = "code";
  dom.chatShell.hidden = true;
  dom.devShell.hidden = true;
  dom.codeShell.hidden = false;
  if (!codeView) {
    codeView = new CodeView(document, codeApi, () => showAgentMode());
    dom.codeShell.replaceChildren(codeView.root);
  }
  void codeView.refresh();
}

function wireCodeView(): void {
  dom.codeToggleBtn.addEventListener("click", () => {
    if (currentMode === "code") {
      showAgentMode();
    } else {
      showCodeView();
    }
  });
}

/** Whether this build has Code Intelligence, said on the button. */
function applyCodeCapability(code: { available: boolean; reason: string | null } | undefined): void {
  const available = code?.available === true;
  dom.codeToggleBtn.disabled = !available;
  dom.codeToggleBtn.title = available
    ? "Browse the indexed code in this workspace"
    : (code?.reason ?? "This server does not report Code Intelligence");
}

function showDeveloperMode(): void {
  currentMode = "dev";
  dom.chatShell.hidden = true;
  dom.codeShell.hidden = true;
  dom.devShell.hidden = false;
  dom.devToggleBtn.classList.add("active");
  dom.devToggleLabel.textContent = "Agent Mode";

  if (!devModeView) {
    devModeView = new DeveloperModeView(
      dom.devShell,
      (modelName: string, baseUrl: string) => {
        void handleOpenInZorp(modelName, baseUrl);
      },
      () => {
        showAgentMode();
      },
    );
  }
  devModeView.render();
}

function showAgentMode(): void {
  currentMode = "agent";
  dom.devShell.hidden = true;
  dom.codeShell.hidden = true;
  dom.chatShell.hidden = false;
  dom.devToggleBtn.classList.remove("active");
  dom.devToggleLabel.textContent = "RL Studio";
}

function toggleDeveloperMode(): void {
  if (currentMode === "agent") {
    showDeveloperMode();
  } else {
    showAgentMode();
  }
}

async function handleOpenInZorp(modelName: string, baseUrl: string): Promise<void> {
  dom.settingsBaseUrl.value = baseUrl;

  let hasOption = Array.from(dom.settingsModelSelect.options).some(
    (opt) => opt.value === modelName,
  );
  if (!hasOption) {
    dom.settingsModelSelect.append(modelOption(modelName));
  }
  dom.settingsModelSelect.value = modelName;
  dom.settingsModelText.value = modelName;

  try {
    const update: SettingsUpdate = {
      provider: "custom",
      base_url: baseUrl,
      model: modelName,
    };
    const saved = await putSettings(update);
    currentSettings = saved;
    applySettingsToForm(saved);
    updateModelBadge(saved);
    updateComposerWarning(saved);
  } catch (e) {
    console.error("Failed to update settings for Open in Zorp:", e);
  }

  showAgentMode();
  startNewChat();
  dom.input.value = "";
  dom.input.focus();
}

function wireDeveloperMode(): void {
  dom.devToggleBtn.addEventListener("click", () => {
    toggleDeveloperMode();
  });
}

/**
 * The first-run flow.
 *
 * Buttons only. Nothing here can start a turn, a panel or an investigate
 * run: it reads and writes settings and that is all it does.
 */
function wireOnboarding(): void {
  dom.onboardWorkspaceSkip.addEventListener("click", () => showOnboardStep("start"));
  dom.onboardBegin.addEventListener("click", () => showOnboardStep("provider"));
  dom.onboardSkip.addEventListener("click", closeOnboarding);
  dom.onboardClose.addEventListener("click", closeOnboarding);
  dom.onboardProviderBack.addEventListener("click", () => showOnboardStep("start"));
  dom.onboardKeyBack.addEventListener("click", () => showOnboardStep("provider"));
  dom.onboardKeyNext.addEventListener("click", () => {
    onboardKey = dom.onboardKey.value;
    showOnboardStep("model");
    void loadOnboardModels();
  });
  dom.onboardModelBack.addEventListener("click", () => {
    showOnboardStep(preset(onboardPreset).needsKey ? "key" : "provider");
  });
  dom.onboardModelNext.addEventListener("click", () => void saveOnboarding());
  dom.onboardDoneBack.addEventListener("click", () => showOnboardStep("provider"));
  dom.onboardFinish.addEventListener("click", () => {
    closeOnboarding();
    dom.input.focus();
  });
  document.addEventListener("keydown", (event) => {
    if (event.key === "Escape" && !dom.onboardOverlay.hidden) {
      closeOnboarding();
    }
  });
}

/* ------------------------------------------------------------------ */
/* approval mode                                                       */
/*                                                                      */
/* One switch, one place it shows, and the server is the only thing     */
/* that decides what it currently is. See src/approval-mode.ts.         */
/* ------------------------------------------------------------------ */

function wireApprovalMode(): void {
  approvalMode.button.addEventListener("click", () => void changeApprovalMode(!autoApprove));
}

/** The read-aloud toggle: a person's switch for speaking answers. */
function wireReadAloud(): void {
  const button = document.getElementById("read-aloud-btn");
  if (!button) return;
  button.addEventListener("click", () => {
    const on = button.getAttribute("aria-pressed") !== "true";
    speechPlayer.setReadAloud(on);
    paintReadAloud(on);
  });
}

function paintReadAloud(on: boolean): void {
  const button = document.getElementById("read-aloud-btn");
  const label = document.getElementById("read-aloud-label");
  if (!button) return;
  button.setAttribute("aria-pressed", on ? "true" : "false");
  if (label) {
    label.textContent = on ? "Read aloud on" : "Read aloud off";
  }
}

/** Show the read-aloud toggle only when the local runtime can speak. */
function updateReadAloudVisibility(): void {
  const button = document.getElementById("read-aloud-btn");
  if (!button) return;
  button.hidden = !speechPlayer.available();
  if (!speechPlayer.available()) {
    paintReadAloud(false);
  }
}

/** Draw the mode, and keep the empty state from contradicting it. */
function paintApprovalMode(): void {
  renderAutoApprove(approvalMode, autoApprove);
  if (dom.transcript.querySelector(".empty")) {
    showEmptyState();
  }
}

/**
 * Ask the server to change the mode, then show whatever it answers.
 *
 * A failed request leaves the page showing the state the server still holds,
 * which is the only honest thing to draw. Turning it off is the direction that
 * matters most here: if that request fails the pill stays red, because the
 * gate really is still down.
 */
async function changeApprovalMode(on: boolean): Promise<boolean> {
  if (!sessionId) {
    // Nothing to tell yet. `submitMessage` sends this the moment a session
    // exists, before the first turn starts.
    autoApprove = on;
    paintApprovalMode();
    return autoApprove;
  }
  try {
    autoApprove = await setAutoApprove(sessionId, on);
  } catch (error) {
    appendError(`Could not change the approval mode: ${describeError(error)}`);
  }
  paintApprovalMode();
  return autoApprove;
}

/**
 * Read the mode back from the server.
 *
 * A reloaded tab and a switched session both know nothing until they ask, and
 * a gate that is down has to be visible from the first paint rather than from
 * the first approval that does not arrive.
 */
async function refreshApprovalMode(): Promise<void> {
  if (!sessionId) {
    autoApprove = true;
    paintApprovalMode();
    return;
  }
  try {
    autoApprove = await getAutoApprove(sessionId);
  } catch {
    // The status pill already reports a server that cannot be reached. What
    // is on the page is the last thing the server said, which is the best
    // available answer.
  }
  paintApprovalMode();
}

/* ------------------------------------------------------------------ */
/* sending a turn                                                      */
/* ------------------------------------------------------------------ */

/** The plus button, a drop on the composer, and an image on the clipboard. */
function wireAttachments(): void {
  dom.attachBtn.addEventListener("click", () => dom.attachInput.click());
  dom.attachInput.addEventListener("change", () => {
    attachments.add(dom.attachInput.files ?? []);
    // So choosing the same file again is a change.
    dom.attachInput.value = "";
    dom.input.focus();
  });

  const carriesFiles = (event: DragEvent): boolean =>
    event.dataTransfer?.types.includes("Files") ?? false;
  dom.composer.addEventListener("dragover", (event) => {
    if (carriesFiles(event)) {
      event.preventDefault();
      dom.composer.classList.add("is-dropping");
    }
  });
  dom.composer.addEventListener("dragleave", (event) => {
    if (!dom.composer.contains(event.relatedTarget as Node | null)) {
      dom.composer.classList.remove("is-dropping");
    }
  });
  dom.composer.addEventListener("drop", (event) => {
    dom.composer.classList.remove("is-dropping");
    if (carriesFiles(event)) {
      event.preventDefault();
      attachments.add(event.dataTransfer?.files ?? []);
    }
  });

  dom.input.addEventListener("paste", (event) => {
    const data = event.clipboardData;
    // A spreadsheet or a document copies its text and a picture of it. The
    // text is what was meant.
    if (!data || data.files.length === 0 || data.types.includes("text/plain")) {
      return;
    }
    event.preventDefault();
    attachments.add(data.files);
  });
}

async function submitMessage(): Promise<void> {
  // Sending ends any open picker: the message is going out as typed.
  slashMenu?.close();
  emojiComplete?.close();
  const raw = dom.input.value.trim();
  if (!raw) {
    if (attachments.count > 0) {
      attachments.say("Write a message to go with the files.");
    }
    return;
  }

  // The one slash command there is. A `startsWith` check and not a command
  // table, because a table for one entry is a table nobody reads; build one
  // when there is a second.
  if (raw === "/compact" || raw.startsWith("/compact ")) {
    dom.input.value = "";
    autoGrowInput();
    await runCompact(raw.slice("/compact".length).trim());
    return;
  }

  dom.input.value = "";
  autoGrowInput();

  // Expand standard emoji shortcodes once, here, so the message the model,
  // the recall index and a later quote all see carries the character rather
  // than a name. Code spans and unknown or custom names are left alone; a
  // custom `:name:` stays for the renderer to draw. This never touches the
  // stored transcript of earlier messages.
  const message = expandShortcodes(raw);
  const files = attachments.take();

  if (turnRunning) {
    messageQueue.push({ text: message, sent: false, files });
    paintQueue();
    return;
  }

  await sendMessage(message, files);
}

/**
 * Send everything queued into the turn that is running: Control+Enter.
 *
 * One at a time and in order, so the turn reads them in the order they were
 * typed. An entry stays in the queue, marked, until a `steered` frame says
 * the turn took it. If the turn ends first, `finishTurn` sends whatever is
 * left as the next turn, which is what the queue always did.
 */
async function steerQueued(): Promise<void> {
  if (!sessionId || !turnRunning) {
    return;
  }
  for (const entry of messageQueue.filter((queued) => !queued.sent && queued.files.length === 0)) {
    entry.sent = true;
    paintQueue();
    try {
      await steerTurn(sessionId, entry.text);
    } catch {
      // Refused, so it is still only queued. Nothing is lost: it goes out
      // when the turn ends. Stop here to keep the order.
      entry.sent = false;
      paintQueue();
      return;
    }
  }
}

/**
 * Summarize the older conversation now, because the person typed
 * `/compact`.
 *
 * The frames do the drawing: the server sends `compacting` and `compacted`
 * on this session's stream and the handler above puts the marker on the
 * page, so a compaction started here looks exactly like one the window
 * filling started. What is left for this function is the two cases the
 * stream has nothing to say about: a conversation with nothing to compact,
 * and a session that does not exist yet.
 */
async function runCompact(focus: string): Promise<void> {
  if (!sessionId) {
    appendActivity(noticeLine("There is no conversation to compact yet."));
    scrollToBottomIfFollowing(isNearBottom());
    return;
  }
  try {
    const result = await compactSession(sessionId, focus);
    if (!result.compacted) {
      // A command that declined, not one that broke, and the server's own
      // words say which.
      appendActivity(noticeLine(result.reason ?? "Not enough messages to compact."));
      scrollToBottomIfFollowing(isNearBottom());
    }
  } catch (error) {
    setCompacting(false);
    appendError(`Could not compact the conversation: ${describeError(error)}`);
    scrollToBottomIfFollowing(isNearBottom());
  }
}

/** Draw the queue from current state. Called on every push and every drain. */
function paintQueue(): void {
  renderQueue(
    document,
    queue,
    messageQueue.map((queued) => queued.text),
    (index) => {
      messageQueue.splice(index, 1);
      paintQueue();
    },
    messageQueue.map((queued) => queued.sent),
    messageQueue.map((queued) => queued.files.length),
  );
}

async function sendMessage(message: string, files: File[]): Promise<void> {
  clearEmptyState();
  appendMessage("user", message, files.map((file) => file.name));
  scrollToBottomIfFollowing(true);

  setTurnRunning(true);
  // Before anything runs, so "what did this turn write" has a baseline. Not
  // awaited: a slow listing must not delay the message.
  void snapshotArtifacts();

  try {
    // First, so a file that has gone missing stops the message rather than
    // leaving an empty conversation behind.
    const uploads = await readUploads(files);
    if (!sessionId) {
      sessionId = await newSession();
      setTitle("New chat");
      await refreshSessions();
      markActiveSession();
      if (currentSessionAgent) {
        await setSessionAgent(sessionId, currentSessionAgent).catch(() => {});
      }
      // Whatever the pill showed before there was a session to hold it is
      // what the person chose, on or off. Tell the server now, before the
      // first tool runs. If that does not land, read back what the server
      // holds rather than leave a pill claiming a mode it never took.
      const wanted = autoApprove;
      try {
        autoApprove = await setAutoApprove(sessionId, wanted);
      } catch {
        autoApprove = await getAutoApprove(sessionId).catch(() => true);
        if (autoApprove !== wanted) {
          appendError(
            wanted
              ? "Could not stand approvals down for this chat, so it will keep asking."
              : "Could not turn asking back on for this chat, so tools still run without asking.",
          );
        }
      }
      paintApprovalMode();
    }
    // The stream for this session is already open and stays open, so the
    // turn's events arrive on it. The replay guard deliberately keeps its high
    // water mark: seq climbs for the life of the session, and resetting it
    // here would let a reconnect mid-turn render the backlog twice.
    await ensureStream(sessionId);
    // The leading `/name` token, when it is a skill this model is offered,
    // is sent as the `skill` field for the server to recheck; a path or an
    // unknown or withheld name is left as plain text and no field is sent.
    // The message itself is sent verbatim, `/name` included, so what is
    // stored is what was typed.
    const chosenSkill = leadingSkill(
      message,
      new Set(installedSkills.map((s) => s.name)),
    );
    // Cleared before the send so a failed start cannot leave a stale skill
    // for a later turn's "did not load" note; set only once the turn is
    // accepted.
    turnSkillLoaded = false;
    turnErrored = false;
    // Set before the send so a 400 fallback below still reports the skill as
    // not loaded (which it was). A send that throws for any other reason
    // never reaches finishTurn, and the next turn clears it, so this cannot
    // leave a stale note.
    turnSkill = chosenSkill;
    // The box is read here and cleared below, so recall is a decision
    // about this message and never a state the next one inherits.
    try {
      await sendTurn(
        sessionId,
        message,
        dom.useMemory.checked,
        chosenSkill ?? undefined,
        turnConnection(),
        uploads,
      );
    } catch (error) {
      // start_turn returns 400 only for an unknown skill ("no installed
      // skill named ..."): the cached listing went stale (a skill
      // uninstalled, or a workspace switch) between the pick and the send.
      // Send the message as plain text rather than losing it, which is what
      // it would have been before this field existed, and keep turnSkill set
      // so the person is told it did not load. Any other failure, including a
      // 400 that is not about the skill, is the outer catch's.
      if (
        chosenSkill &&
        error instanceof ApiError &&
        error.status === 400 &&
        error.message.includes("installed skill")
      ) {
        await sendTurn(
          sessionId,
          message,
          dom.useMemory.checked,
          undefined,
          turnConnection(),
          uploads,
        );
      } else {
        throw error;
      }
    }
    dom.useMemory.checked = false;
  } catch (error) {
    setTurnRunning(false);
    // They were not sent. Choosing ten files again is not a fair price for
    // a refused message.
    attachments.add(files);
    if (error instanceof TurnBusyError) {
      appendError("A turn is already running on this session. Wait for it to finish.");
    } else {
      appendError(describeError(error));
    }
    scrollToBottomIfFollowing(true);
  }
}

/**
 * Zorp mode: what the last attempt was about.
 *
 * Held because the ledger is read back by question, not by track id, and
 * because a run that failed still recorded the conditions it started
 * under. Without this the page would have nothing to ask about after an
 * attempt that did not reach its closing frame.
 */
let zorpQuestion: string | null = null;
/** Whether the running turn is a Zorp mode attempt rather than a turn. */
let zorpRunning = false;

/**
 * The question waiting on a pre-registration typed by hand.
 *
 * Set when the server says an attempt could not start because nothing had
 * committed a metric and a threshold for it, and read back when the form
 * is submitted. Held here rather than left in the composer because the
 * composer is cleared on send and the person may well type something else
 * into it while deciding what to measure.
 */
let pendingPrereg: string | null = null;

function wireZorpMode(): void {
  dom.zorpForm.addEventListener("submit", (event) => {
    event.preventDefault();
    const question = pendingPrereg ?? dom.input.value.trim();
    void submitInvestigate(question, readPreregFields());
  });
  // Asked once, on load. Both facts are properties of the server binary
  // and its environment, and neither changes while the page is open.
  void refreshZorpStatus();
}

/**
 * Open the pre-registration form for a question the model would not
 * commit one for.
 *
 * The escalation, and the only thing that opens this panel now. It shows
 * the question through `textContent`, which is the rule everywhere model
 * output and user text reach the page.
 */
function openPreregEscalation(question: string): void {
  pendingPrereg = question;
  dom.zorpPanelQuestion.textContent = question;
  dom.zorpPanel.hidden = false;
  dom.zorpMetric.focus();
}

/** Close the form and forget what it was for. */
function closePreregEscalation(): void {
  pendingPrereg = null;
  dom.zorpPanel.hidden = true;
}

/**
 * The three fields, as a pre-registration, or null when they are empty.
 *
 * All three or none, the rule the server enforces too. Half of one is
 * left to the server to refuse rather than second-guessed here.
 */
function readPreregFields(): Preregistration | null {
  const metric = dom.zorpMetric.value.trim();
  const thresholdText = dom.zorpThreshold.value.trim();
  if (metric === "" && thresholdText === "") {
    return null;
  }
  return {
    metric_name: metric,
    kill_threshold: Number(thresholdText),
    threshold_direction: dom.zorpDirection.value as Preregistration["threshold_direction"],
  };
}

/**
 * Say whether Zorp mode can run here, and whether it will forecast.
 *
 * Both come from the server. `available` is what its binary was built
 * with: the research feature is opt-in and an ordinary chat server does
 * not have it, so the honest thing is to say so rather than to offer a
 * button that 501s.
 *
 * Forecasting is reported and never set. It costs a model call on every
 * attempt, it is off by default, and a browser control that turned it on
 * would be one page changing what the server does for everyone using it.
 */
async function refreshZorpStatus(): Promise<void> {
  try {
    const status = await getInvestigateStatus();
    if (!status.available) {
      dom.zorpStatus.textContent =
        "This server was built without the research feature, so it cannot run an attempt. Rebuild zorp-web with --features research.";
      dom.zorpRun.disabled = true;
      return;
    }
    // The button ships hidden and is revealed only once the server says it
    // has the feature, for the reason the status line gives: a control
    // that 501s is worse than one that is not there.
    dom.investigateRun.hidden = false;
    // Same rule: a control that cannot do anything is worse
    // than one that is not there.
    dom.composerCheckpoints.hidden = false;
    dom.zorpStatus.textContent = status.forecasting
      ? "Forecasting is on, so each attempt records an expectation before it runs."
      : "Forecasting is off, so no expectation is recorded and nothing can be scored for calibration. It is set where the server runs, not here.";
  } catch (error) {
    dom.zorpStatus.textContent = describeError(error);
  }
}

/**
 * Run one pre-registered attempt.
 *
 * A person presses this. There is no tool that reaches it and there must
 * never be one: an attempt writes to a pre-registered evidence record
 * and to the aryabhatta ledger, so a model that could start one could
 * feed the record it is later read against.
 *
 * `prereg` is null on the normal path: the button sends the question with
 * no commitment, the server reads one out of it, and only a model that
 * would not stand behind a proposal sends the person to the form. When
 * it is not null it is all three fields, checked here so a typo does not
 * cost a round trip.
 */
async function submitInvestigate(
  question: string,
  prereg: Preregistration | null,
): Promise<void> {
  if (turnRunning) {
    return;
  }
  if (!question) {
    appendError("Zorp mode needs a question. There is nothing to pre-register an attempt against.");
    scrollToBottomIfFollowing(true);
    return;
  }

  if (prereg) {
    if (prereg.metric_name === "") {
      appendError(
        "A pre-registration is a metric and a kill threshold together. Give both, or leave both empty to reuse the one already recorded for this question.",
      );
      scrollToBottomIfFollowing(true);
      return;
    }
    if (!Number.isFinite(prereg.kill_threshold)) {
      appendError("The kill threshold has to be a finite number.");
      scrollToBottomIfFollowing(true);
      return;
    }
  }

  // Whichever control started this, the question has been taken. The
  // composer is cleared so the run reads like a sent message, and the
  // form closes because what it was open for is now in flight.
  if (dom.input.value.trim() === question) {
    dom.input.value = "";
    autoGrowInput();
  }
  closePreregEscalation();

  clearEmptyState();
  appendMessage("user", question);
  scrollToBottomIfFollowing(true);
  setTurnRunning(true);
  zorpRunning = true;
  zorpQuestion = question;

  try {
    if (!sessionId) {
      sessionId = await newSession();
      setTitle("Zorp mode");
      await refreshSessions();
      markActiveSession();
    }
    await ensureStream(sessionId);
    await startInvestigate(sessionId, question, prereg, dom.askCheckpoints.checked);
  } catch (error) {
    setTurnRunning(false);
    zorpRunning = false;
    if (error instanceof TurnBusyError) {
      appendError("A turn is already running on this session. Wait for it to finish.");
    } else {
      appendError(describeError(error));
    }
    scrollToBottomIfFollowing(true);
  }
}

/**
 * Read back what the attempt left in the ledger.
 *
 * A separate read rather than a payload on the closing frame, on
 * purpose. Conditions are recorded before the work starts, so an attempt
 * that fell over still left something worth showing, and a read the page
 * can repeat is the only shape that covers both endings.
 */
async function showZorpLedger(): Promise<void> {
  if (!zorpQuestion) {
    return;
  }
  try {
    zorpView.showLedger(await getLedger(zorpQuestion));
  } catch (error) {
    appendError(describeError(error));
  }
  scrollToBottomIfFollowing(true);
}

/**
 * Launch a review panel over whatever is in the composer.
 *
 * The composer, not a file picker, and not the transcript. The material
 * has to be something the reader chose and can see, because a panel that
 * quietly reviewed "the last answer" would produce five confident
 * verdicts about a target the reader never confirmed.
 *
 * The whole default panel every time. Choosing lenses is deliberately not
 * offered yet: a reader who can pick the reviewers can pick the ones
 * likely to agree with them, which is the opposite of adversarial. The
 * server accepts a subset, so this is a decision about the page and not a
 * limit of the API.
 */
async function submitPanel(): Promise<void> {
  const body = dom.input.value.trim();
  if (turnRunning) {
    return;
  }
  if (!body) {
    appendError(
      "Put the material to review in the composer first. A panel over an empty target is five agents confidently reviewing nothing.",
    );
    scrollToBottomIfFollowing(true);
    return;
  }

  dom.input.value = "";
  autoGrowInput();
  clearEmptyState();
  appendMessage("user", body);
  scrollToBottomIfFollowing(true);
  setTurnRunning(true);

  try {
    if (!sessionId) {
      sessionId = await newSession();
      setTitle("Review panel");
      await refreshSessions();
      markActiveSession();
    }
    await ensureStream(sessionId);
    await startPanel(sessionId, "the text you sent", body, []);
  } catch (error) {
    setTurnRunning(false);
    if (error instanceof TurnBusyError) {
      appendError("A turn is already running on this session. Wait for it to finish.");
    } else {
      appendError(describeError(error));
    }
    scrollToBottomIfFollowing(true);
  }
}

/**
 * Ask the server to end the running turn.
 *
 * This does not end the turn here. The server stops the agent and the agent
 * closes the turn on the stream, the same as every other ending, and the UI
 * goes back to idle when `done` arrives. Ending it locally would put the
 * composer back and leave the agent running, which is worse than no button:
 * the next thing written to the workspace would come from a turn the page says
 * is over.
 *
 * The exception is a server that says nothing was running. Then this page's
 * idea of the session is the stale one, and the honest fix is to go idle.
 */
async function stopRunningTurn(): Promise<void> {
  if (!sessionId || !turnRunning) {
    return;
  }
  setSendControl(dom.send, "stopping");
  try {
    await stopTurn(sessionId);
  } catch (error) {
    if (error instanceof NothingRunningError) {
      finishTurn();
      return;
    }
    // The run is still going and the button has to stay a stop button, or
    // there is no second chance at it.
    setSendControl(dom.send, "stop");
    appendError(`Could not stop the turn: ${describeError(error)}`);
    scrollToBottomIfFollowing(true);
  }
}

/**
 * Open the event stream for a session, reusing the one already open for it.
 *
 * There is one stream per session and it lives as long as the session is on
 * screen, which is what the server's long lived SSE response is for. Every
 * turn arrives on it, so nothing here reopens it between turns.
 *
 * With `joining` set, the server's replay is buffered rather than rendered.
 * That replay may describe a turn that already finished, in which case the
 * stored transcript already covers it and rendering it again would double the
 * conversation. See `applyCatchUp`.
 */
async function ensureStream(id: string, joining = false): Promise<void> {
  if (stream && streamSessionId === id) {
    return;
  }
  closeStream();
  lastSeq = -1;
  catchUp = joining ? [] : null;
  const opened = streamEvents(id, handleEvent, handleStreamStatus);
  stream = opened;
  streamSessionId = id;
  await Promise.race([opened.opened, delay(STREAM_OPEN_TIMEOUT_MS)]);
  if (joining) {
    await delay(CATCH_UP_MS);
    if (streamSessionId === id) {
      applyCatchUp();
    }
  }
}

/**
 * Decide what the buffered replay was. Everything up to and including the last
 * `done` belongs to a turn that already finished, so the stored transcript has
 * it. Anything after that is a turn still in flight and worth joining.
 */
function applyCatchUp(): void {
  const buffered = catchUp ?? [];
  catchUp = null;

  let start = 0;
  for (let index = buffered.length - 1; index >= 0; index -= 1) {
    if (buffered[index].type === "done") {
      start = index + 1;
      break;
    }
  }

  if (start >= buffered.length) {
    return;
  }
  setTurnRunning(true);
  for (const event of buffered.slice(start)) {
    applyEvent(event);
  }
  dom.scroller.scrollTop = dom.scroller.scrollHeight;
}

function handleStreamStatus(status: StreamStatus): void {
  if (status === "open") {
    setStatus("live", turnRunning ? "running" : "connected");
    return;
  }
  if (status === "connecting") {
    setStatus("wait", "connecting");
    return;
  }
  if (status === "reconnecting") {
    setStatus("wait", "reconnecting");
    return;
  }
  setStatus("idle", "disconnected");
}

/* ------------------------------------------------------------------ */
/* event handling                                                      */
/* ------------------------------------------------------------------ */

function handleEvent(event: ZorpEvent): void {
  // A reconnect replays from the last id the browser saw. Dropping anything at
  // or below the high water mark keeps a generous replay from doubling the
  // transcript. The mark only resets when a stream is opened from scratch,
  // because seq climbs for the whole session and never restarts per turn.
  if (typeof event.seq === "number" && event.seq <= lastSeq) {
    return;
  }
  if (typeof event.seq === "number") {
    lastSeq = event.seq;
  }

  if (catchUp) {
    catchUp.push(event);
    return;
  }
  applyEvent(event);
}

function applyEvent(event: ZorpEvent): void {
  const following = isNearBottom();

  // See endsStreamedMessage for which events close the message being
  // streamed and, more importantly, which ones must not.
  if (endsStreamedMessage(event.type)) {
    // The loop records nothing for a reply that never finished, so a row an
    // error, a stop or the end of the turn cuts off is on the page and not
    // in the store. Anything else that ends a row is the loop moving on
    // after a whole reply, which is recorded. The branch count needs to
    // know which, or it drifts from the server's by one per cut-off row.
    const kept = event.type !== "error" && event.type !== "stopped" && event.type !== "done";
    finishStream(null, kept);
  }

  switch (event.type) {
    case "working":
      workingDepth += 1;
      updateWorking();
      break;

    case "working_done":
      workingDepth = Math.max(0, workingDepth - 1);
      updateWorking();
      break;

    case "tool_started":
      // Two starts with no result between them cannot happen while tools run
      // one at a time; if it ever does, the first must not spin forever.
      abandonPendingTool("This call never reported a result");
      pendingTool = { name: event.name, node: startedLine(document, event.name, event.phrase) };
      appendActivity(pendingTool.node);
      break;

    case "tool":
      // A `skill` tool call that reported a non-failing result is the only
      // way a skill loads; record it so the "did not load" note is not shown
      // this turn. Keyed on the result, not the start, so an errored load
      // does not count. The event carries the tool name but not which skill,
      // so this records that a skill loaded, not which one (see ADR 0147).
      if (event.name === "skill" && stateForStatus(event.summary) !== "activity-fail") {
        turnSkillLoaded = true;
      }
      if (pendingTool && pendingTool.name === event.name) {
        settleLine(pendingTool.node, event.summary);
        pendingTool = null;
      } else {
        abandonPendingTool("This call never reported a result");
        appendActivity(activityLine(event.name, event.summary, event.phrase));
      }
      // A tool ran, so the workspace may have changed. The name and summary
      // are not read for a path: what got written is a question for the
      // directory, not for the tool that claims to have written it.
      void checkForProducedArtifacts();
      break;

    case "verify":
      appendActivity(verifyLine(event.command, event.passed));
      break;

    case "notice":
      appendActivity(noticeLine(event.text));
      break;

    case "assistant_delta":
      appendStreamDelta(event.text);
      break;

    case "steered": {
      // The turn took a message that was sent into it. It leaves the queue
      // and joins the transcript here, which is where the store has it.
      const at = messageQueue.findIndex((queued) => queued.sent && queued.text === event.text);
      if (at !== -1) {
        messageQueue.splice(at, 1);
        paintQueue();
      }
      appendMessage("user", event.text);
      break;
    }

    case "assistant_withdrawn": {
      const status =
        `the provider dropped this answer after ${event.events} events; ` +
        `asking again (${event.reask} of ${event.bound})`;
      // Nothing open means nothing visible streamed, which happens when
      // the dead reply was all reasoning. The line still belongs on the
      // page, so it goes in with the activity.
      if (!streamed.withdraw(status)) appendActivity(noticeLine(status));
      break;
    }

    case "assistant":
      finishStream(event.text);
      break;

    case "approval_request":
      appendApproval(event.id, event.tool, event.arguments);
      break;

    case "context":
      showMeter(meterElements(), {
        used_tokens: event.used_tokens,
        limit_tokens: event.limit_tokens,
        source: event.source,
      });
      break;

    case "compacting":
      // A model call the person did not ask for, sitting between their
      // message and their answer. Saying so beats a page that looks hung,
      // and the send button goes down because a second turn now would race
      // the compaction for the transcript.
      closeActivityGroup();
      compactingMessages = event.messages;
      setCompacting(true);
      break;

    case "compacted":
      setCompacting(false);
      if (event.ok) {
        // A seam in the transcript, not an activity line: the older
        // conversation is not in the request any more, and that is a fact
        // about the conversation rather than about something the agent did.
        closeActivityGroup();
        dom.transcript.append(
          compactionMarker(document, {
            messages: compactingMessages,
            tokens_before: event.tokens_before,
            tokens_after: event.tokens_after,
            summary: event.summary ?? "",
          }),
        );
        scrollToBottomIfFollowing(isNearBottom());
      } else {
        // The turn went ahead on the deterministic elision that has always
        // been there. The server's own words say why the summary did not
        // happen.
        appendActivity(
          noticeLine(
            `The conversation could not be summarized: ${event.reason ?? "no reason given"}. ` +
              "Older material was dropped from this request instead; the full transcript is still on disk.",
          ),
        );
      }
      break;

    case "memory":
      // Above the answer, because it is the reason for the answer. An
      // activity line would put it in with the tool calls, where it reads
      // as something the agent did rather than as something it was told.
      closeActivityGroup();
      appendMemoryNote(event);
      break;

    case "session_title":
      // The server named this conversation. Rename it in place rather than
      // asking for the list again: the event carries the whole answer, and
      // it lands after `done` has already refreshed the sidebar once.
      renameSession(event.title);
      break;

    case "error":
      turnErrored = true;
      appendError(event.message);
      // A turn that failed is still a turn that ran, and the server sends
      // `error` instead of `done` rather than as well as it, so without this
      // a run that wrote three files and then lost the model would leave them
      // unmentioned.
      void checkForProducedArtifacts(true);
      break;

    case "stopped":
      turnStopped = true;
      appendStopped();
      // A stopped run wrote whatever it wrote before it was stopped, and
      // those files are exactly the ones worth looking at.
      void checkForProducedArtifacts(true);
      break;

    case "reviewer_started":
      // Activity grouping is for consecutive tool lines and a panel block
      // is not one, so the group is broken here or the next tool line
      // would try to join a group the panel already interrupted.
      closeActivityGroup();
      panelView.start(event.lens);
      break;

    case "reviewer_finished":
      closeActivityGroup();
      panelView.finish(event.lens, event.findings);
      break;

    case "reviewer_failed":
      closeActivityGroup();
      panelView.fail(event.lens, event.why);
      break;

    case "panel_done":
      closeActivityGroup();
      panelView.done(event);
      break;

    case "investigate_progress":
      // Grouping is for consecutive tool lines, and the Zorp block is not
      // one, so the group is broken here or the next tool line would try
      // to join a group this interrupted. Same reason the panel does it.
      closeActivityGroup();
      zorpView.progress(event);
      break;

    case "checkpoint_request":
      closeActivityGroup();
      appendCheckpoint(event.kind, event.prompt);
      break;

    case "investigate_done":
      closeActivityGroup();
      zorpView.done(event);
      // Nothing committed a metric for this question and the model would
      // not propose one. The person is asked, which is the whole point of
      // letting a model propose in the first place: a threshold it had to
      // invent is worse than no attempt, because it looks like evidence
      // afterwards.
      if (event.needs_prereg && zorpQuestion) {
        openPreregEscalation(zorpQuestion);
      }
      // The point of the run. The attempts are the evidence and this is
      // the thing a person actually takes away, so it is opened rather
      // than mentioned: a link in the transcript would leave the work one
      // more click away than the chat answer it replaces.
      if (event.artifact) {
        showArtifactsPane();
        void showArtifact(event.artifact);
      }
      break;

    case "done":
      closeActivityGroup();
      // A panel that ended without a `panel_done`, which is what a stop
      // or an error looks like, leaves its block on the page with its
      // reviewers in whatever state they reached. Forgetting it here is
      // what stops the next panel appending to a stale block.
      panelView.close();
      // The ledger read happens here rather than on `investigate_done`,
      // because an attempt that failed or was stopped never sends one
      // and still recorded the conditions it started under. Reading on
      // every ending is what makes those visible.
      if (zorpRunning) {
        zorpRunning = false;
        void showZorpLedger().then(() => zorpView.close());
      }
      finishTurn();
      break;
  }

  scrollToBottomIfFollowing(following);
}

function finishTurn(): void {
  setTurnRunning(false);
  // A call that started and never reported must not go on spinning once the
  // turn is over. `done` follows `error` and `stopped` alike, so this one
  // place covers every ending.
  abandonPendingTool("The turn ended before this call reported");
  workingDepth = 0;
  updateWorking();
  // Settled with the reason, so a card left open by a stop does not claim it
  // timed out. The server denied it either way; what differs is who decided.
  expirePendingApprovals(turnStopped ? "stopped" : "expired");
  // A checkpoint the run never got an answer for. Not a rejection: the
  // server wrote no decision and the track is untouched, and saying
  // "denied" here would report a kill that did not happen.
  if (pendingCheckpoint) {
    pendingCheckpoint.settle(turnStopped ? "stopped" : "abandoned");
    pendingCheckpoint = null;
  }
  const ranToCompletion = !turnStopped && !turnErrored;
  turnStopped = false;
  turnErrored = false;
  // The person chose a skill for this turn and no `skill` tool call fired, so
  // it was not loaded. Said in a line under the answer, derived in code from
  // the turn's tool events, so the person can see whether what they asked for
  // happened. Only on a turn that ran to completion: a stopped or errored
  // turn never got its chance, so reporting "did not load" would blame the
  // model for an interruption. The note goes through `textContent`.
  if (turnSkill && !turnSkillLoaded && ranToCompletion) {
    appendActivity(noticeLine(`The model did not load \`${turnSkill}\``));
  }
  turnSkill = null;
  turnSkillLoaded = false;
  void refreshSessions();
  // Forced past the poll interval: this is the last chance to notice what the
  // run wrote, and a file written in the final second is the interesting one.
  void checkForProducedArtifacts(true);

  // The turn is over, so anything sent into it and not taken went nowhere.
  for (const queued of messageQueue) {
    queued.sent = false;
  }
  const next = messageQueue.shift();
  if (next !== undefined) {
    paintQueue();
    void sendMessage(next.text, next.files);
  }
}

/**
 * Say that the conversation is being summarized, and hold the send button.
 *
 * The button goes down rather than becoming a stop button: compaction is
 * one blocking model call, there is nothing to stop halfway that would
 * leave the transcript in a state worth having, and the server answers 409
 * to a turn started underneath it anyway.
 */
function setCompacting(active: boolean): void {
  dom.composer.classList.toggle("is-compacting", active);
  dom.send.disabled = active;
  if (active) {
    dom.compactingStatus.hidden = false;
    dom.compactingStatus.textContent =
      "Summarizing the conversation so it fits the model's window";
  } else {
    dom.compactingStatus.hidden = true;
    dom.compactingStatus.textContent = "";
    // A turn that is still running keeps its stop button; one that is not
    // gets its arrow back.
    dom.send.disabled = false;
  }
}

function setTurnRunning(running: boolean): void {
  turnRunning = running;
  // One control: an arrow that sends while idle, a square that stops while a
  // turn runs. It used to be disabled for the length of the run, which is why
  // there was no way to stop anything.
  setSendControl(dom.send, running ? "stop" : "send");
  // A second panel while one is running would be refused by the server
  // anyway; disabling it says so before the click rather than after.
  dom.reviewPanel.disabled = running;
  dom.investigateRun.disabled = running;
  // Same for an attempt, which occupies the session the same way. The
  // toggle stays live so the form can be read while something runs; only
  // the control that would start a second one goes down.
  dom.zorpRun.disabled = running;
  // A branch copies the store, and the store is being written to while a
  // turn runs; the server answers 409 to the same request.
  for (const button of Array.from(dom.transcript.querySelectorAll<HTMLButtonElement>(".branch-btn"))) {
    button.disabled = running;
  }
  dom.composer.classList.toggle("is-busy", running);
  if (running) {
    turnStopped = false;
    dom.workingVerb.textContent = pick(WORKING_VERBS);
    startSpinner();
    setStatus("live", "running");
  } else {
    stopSpinner();
    if (dom.status.dataset.state === "live") {
      setStatus("live", "connected");
    }
  }
  updateWorking();
}

function updateWorking(): void {
  dom.working.hidden = !(turnRunning || workingDepth > 0);
}

function meterElements(): MeterElements {
  return {
    root: dom.contextMeter,
    fill: dom.contextBarFill,
    text: dom.contextMeterText,
  };
}

/**
 * Put the meter away.
 *
 * Called whenever the conversation on screen changes. A reading belongs to
 * one session's transcript, and leaving the last one up while a different
 * session loads would state a number about a conversation it was never
 * measured on. The next turn puts it back within a second.
 */
function forgetContextReading(): void {
  clearMeter(meterElements());
}

function startSpinner(): void {
  if (spinnerTimer !== null || prefersReducedMotion()) {
    dom.workingSpinner.textContent = "●";
    return;
  }
  spinnerTimer = window.setInterval(() => {
    spinnerFrame = (spinnerFrame + 1) % SPINNER_FRAMES.length;
    dom.workingSpinner.textContent = SPINNER_FRAMES[spinnerFrame];
  }, 90);
}

function stopSpinner(): void {
  if (spinnerTimer !== null) {
    window.clearInterval(spinnerTimer);
    spinnerTimer = null;
  }
}

/* ------------------------------------------------------------------ */
/* transcript rendering                                                */
/* ------------------------------------------------------------------ */

/* ---- streaming ---- */

/**
 * The assistant message currently being streamed.
 *
 * Fragments are a preview. The server states the finished answer exactly
 * once, in an `assistant` event, and that is what ends up on the page.
 */
/**
 * The answers on the page, counted the way the server counts them so a
 * Branch button can name one. Both draw paths meet in `answerControls`,
 * which is where each answer takes its number.
 */
const answers = new AnswerCount();

/**
 * Whether the row `streamed.finish` is closing made it into the store. Set
 * for the length of that call, because the callback below cannot be told
 * per call and the answer differs per event: see `applyEvent`.
 */
let finishKept = true;

const streamed = new StreamedMessage(
  dom.transcript,
  renderMarkdown,
  undefined,
  undefined,
  (row, text) => {
    // Before the controls go on, so the pass walks the answer and nothing
    // else. A file the answer named opens in the pane from here.
    linkFiles(row, knownArtifacts, openArtifactFromAnswer);
    row.append(answerControls(text, answers.next(text, finishKept)));
    // Read-aloud speaks a live answer as it finishes. Only here, the live
    // streaming path, so reopening a conversation does not read its history
    // aloud. Speaking is only ever rendered answer text.
    if (speechPlayer.isReadAloud()) {
      void speechPlayer.speak(text);
    }
  },
);

function appendStreamDelta(chunk: string): void {
  if (!streamed.open) closeActivityGroup();
  streamed.append(chunk);
}

function finishStream(authoritative: string | null, kept = true): void {
  finishKept = kept;
  const handled = streamed.finish(authoritative);
  finishKept = true;
  if (!handled && authoritative !== null) {
    appendMessage("assistant", authoritative);
  }
}

function appendMessage(
  role: "user" | "assistant",
  text: string,
  files: readonly string[] = [],
): void {
  closeActivityGroup();
  const row = el("article", `msg msg-${role}`);
  const label = el("div", "msg-role");
  label.textContent = role === "user" ? "You" : "zorp";
  const body = el("div", "msg-body");
  // What the user typed is shown as they typed it. Running their own message
  // through a markdown renderer would mean a question containing `#` or `*`
  // came back looking like something they did not write.
  if (role === "user") {
    renderRichText(body, text);
    // Remember the prompt so a work-log entry can record what its answer
    // replied to.
    lastUserText = text;
  } else {
    renderMarkdown(body, text);
    // A file the answer names is worth a click rather than a hunt through the
    // Files pane. The listing decides what is a file, so an answer drawn
    // before the listing arrives gets its links when it does: see
    // `noteArtifacts`.
    linkFiles(body, knownArtifacts, openArtifactFromAnswer);
  }
  row.append(label, body);
  const attached = attachedNames(document, files);
  if (attached) {
    row.append(attached);
  }
  if (role === "assistant") {
    row.append(answerControls(text, answers.next(text)));
  }
  dom.transcript.append(row);
}

/**
 * The controls under one answer: copy it, copy it framed for another
 * assistant, or branch the chat at it.
 *
 * `navigator.clipboard` is absent outside a secure context, and a browser can
 * refuse the write even inside one. Both arrive at the button as a rejected
 * promise, which is what makes it say "Copy failed" rather than appear to
 * work. Loopback counts as secure, so the ordinary case is fine.
 *
 * `ordinal` is the answer's number on the server, or null for a row the
 * store does not have, which gets no Branch: there is nothing to branch at.
 */
function answerControls(text: string, ordinal: number | null): HTMLElement {
  const row = answerActions(document, () => text, (value) =>
    navigator.clipboard
      ? navigator.clipboard.writeText(value)
      : Promise.reject(new Error("this browser offers no clipboard here")),
  );
  if (ordinal !== null) {
    const branch = branchButton(document, () => branchChat(ordinal));
    // A row drawn mid-turn, which is what a reply that went on to call a
    // tool is, starts the way `setTurnRunning` would leave it.
    branch.disabled = turnRunning;
    row.append(branch);
  }
  // RL Studio feedback: thumbs and a better-answer control, shown only when
  // the build has RL Studio. A person's click is the only signal recorded.
  if (currentCapabilities?.rl_studio?.available) {
    row.append(
      feedbackControls(
        document,
        {
          sessionId,
          model: currentSettings?.model ?? "",
          prompt: lastUserText,
          answer: text,
        },
        { record: recordWorkLog, setFeedback: setWorkLogFeedback },
      ),
    );
  }
  // Hidden unless the local speech runtime is available; speaking is the
  // person's to start, never the model's.
  row.append(speakerButton(document, speechPlayer, () => text));
  return row;
}

/**
 * Copy this chat up to the answer the button sits under into a new one, and
 * open it. The original is left as it was, which is the point: the person
 * goes on from that answer down another path without losing this one.
 */
async function branchChat(answer: number): Promise<void> {
  if (!sessionId) {
    return;
  }
  let id: string;
  try {
    id = await branchSession(sessionId, answer);
  } catch (error) {
    appendError(`Could not branch this chat: ${describeError(error)}`);
    return;
  }
  await refreshSessions();
  await openSession(sessions.find((session) => session.id === id) ?? { id, title: UNTITLED, updated_at: "" });
}

/**
 * The CLI's shape, less the result word: a bullet and the phrase, with the
 * result as the bullet's colour. The line is built in `src/activity-line.ts`:
 * the model's own description of the call when it gave one, else a phrase
 * computed from the command, the full command under the line for a click,
 * and the status word in the title and under the command. The approval
 * card is deliberately not this: what a person approves is shown
 * whole until they have decided.
 */
function activityLine(name: string, summary: string, phrase?: string): HTMLElement {
  return toolLine(document, name, summary, phrase);
}

/** Settle the pending line, if there is one, as failed, with `why` as its status. */
function abandonPendingTool(why: string): void {
  if (!pendingTool) return;
  settleLine(pendingTool.node, why, "activity-fail");
  pendingTool = null;
}

/** Not a tool line, so it keeps its word; the colour classes are the same. */
function verifyLine(command: string, passed: boolean): HTMLElement {
  const word = passed ? "passed" : "failed";
  const node = callLine(document, "verify", command, null, word);
  settleLine(node, word);
  return node;
}

function noticeLine(text: string): HTMLElement {
  const line = el("div", "activity-line activity-notice");
  line.append(mono("activity-summary", text));
  return line;
}

/**
 * Consecutive activity lines share one group, collapsed to a single line
 * that says what the latest one is doing. Nothing here scrolls: `applyEvent`
 * decides that once, after the event, from where the reader was before it.
 */
function appendActivity(line: HTMLElement): void {
  if (!activityGroup) {
    activityGroup = newActivityGroup(document);
    dom.transcript.append(activityGroup.root);
  }
  activityGroup.append(line);
}

/**
 * The one place a group is finished. Whatever interrupts the run of lines,
 * an answer, a card, a panel, the end of the turn, comes through here, so
 * the summary turns into its count exactly once.
 */
function closeActivityGroup(): void {
  activityGroup?.close();
  activityGroup = null;
}

/**
 * Draw what this turn recalled, before the answer that used it.
 *
 * The rendering lives in `src/memory-note.ts` and every string in it goes
 * through `textContent`: a recalled snippet is text out of an old
 * conversation, which can be a tool result or a page the agent fetched.
 */
function appendMemoryNote(event: MemoryEvent): void {
  const card = renderMemoryNote(
    document,
    coerceCitations(event.used),
    event.unavailable ?? null,
    (id) => {
      const known = sessions.find((session) => session.id === id);
      void openSession(known ?? { id, title: "", updated_at: "" });
      closeSidebar();
    },
  );
  dom.transcript.append(card);
}

/**
 * Say what went wrong, or fix the one thing that can be fixed from here.
 *
 * The hook is here and not at the three start sites because a workspace can
 * go missing on the event stream too, and `error` events land through this
 * same function. A person who never saw the first-run flow, because their
 * model was already configured, meets the missing workspace exactly once:
 * when they press send. An error card saying "no workspace chosen" would
 * leave them reading about a setting with no way to reach it.
 */
function appendError(message: string): void {
  if (needsWorkspace(message)) {
    void openWorkspacePicker(WORKSPACE_REASON);
    return;
  }
  closeActivityGroup();
  const card = el("div", "card card-error");
  const head = el("div", "card-head");
  head.append(glyph("alert"), textNode("span", "card-title", "Something went wrong"));
  const body = el("p", "card-body");
  // Servers that are not zorp answer with HTML. Pasting a whole error page
  // into the transcript tells a reader nothing and looks broken.
  body.textContent = message.trimStart().startsWith("<")
    ? "The server did not answer with JSON. Check that ZORP_API_BASE points at a zorp server."
    : message;
  card.append(head, body);
  dom.transcript.append(card);
}

/**
 * The turn was stopped by hand.
 *
 * A card rather than an activity line, and deliberately not an error card. The
 * run ended without an answer, and the reader needs to know that it ended
 * because they said so and not because something broke. Whatever the model had
 * streamed by then is above this and stays.
 */
function appendStopped(): void {
  closeActivityGroup();
  const card = el("div", "card card-stopped");
  const head = el("div", "card-head");
  head.append(glyph("stop"), textNode("span", "card-title", "Stopped"));
  const body = el("p", "card-body");
  body.textContent =
    "You stopped this turn. The agent is not running any more, and anything it had already written is still there.";
  card.append(head, body);
  dom.transcript.append(card);
}

/**
 * The security boundary of the product. The agent is parked until one of these
 * buttons is pressed, and nothing here presses one automatically. The card
 * itself is built in `src/approval-card.ts`; this wires its buttons to the
 * server and keeps it in the pending set until it settles.
 */
function appendApproval(id: string, tool: string, args: string): void {
  closeActivityGroup();

  const card = approvalCard(document, tool, args, glyph("shield"));
  dom.transcript.append(card.root);

  const settle = (outcome: ApprovalOutcome): void => {
    card.settle(outcome);
    pendingApprovals.delete(id);
  };

  const decide = async (allow: boolean): Promise<void> => {
    if (!sessionId) {
      return;
    }
    card.enable(false);
    card.note("Sending your decision…");
    try {
      await approve(sessionId, id, allow);
      settle(allow ? "allowed" : "denied");
    } catch (error) {
      card.enable(true);
      card.note(`Could not send the decision: ${describeError(error)}`);
    }
  };

  /**
   * Allow this one and stop asking about the rest.
   *
   * Two steps in one click, and the mode goes first on purpose: if the server
   * will not take it, this call stays parked and the card goes back to three
   * buttons rather than approving something under a promise that was not kept.
   */
  const decideAll = async (): Promise<void> => {
    card.enable(false);
    card.note("Standing approvals down for this chat…");
    if (!(await changeApprovalMode(true))) {
      card.enable(true);
      card.note("The approval mode did not change, so this is still your decision.");
      return;
    }
    await decide(true);
  };

  card.allow.addEventListener("click", () => void decide(true));
  card.deny.addEventListener("click", () => void decide(false));
  card.allowAll.addEventListener("click", () => void decideAll());

  pendingApprovals.set(id, { settle });
}

/**
 * Ask the person whether this track stays alive.
 *
 * The run is parked on it. Nothing here presses a button, and five
 * minutes with no answer ends the run with an error rather than a
 * rejection, because nobody answering is not the same fact as somebody
 * saying no: a rejection kills the track and gets written into the
 * evidence record.
 */
function appendCheckpoint(kind: string, prompt: string): void {
  closeActivityGroup();

  const card = checkpointCard(document, kind, prompt, glyph("shield"));
  dom.transcript.append(card.root);

  const decide = async (allow: boolean): Promise<void> => {
    if (!sessionId) {
      return;
    }
    card.enable(false);
    card.note("Sending your decision…");
    try {
      await resolveCheckpoint(sessionId, allow);
      card.settle(allow ? "kept" : "killed");
      pendingCheckpoint = null;
    } catch (error) {
      card.enable(true);
      card.note(`Could not send the decision: ${describeError(error)}`);
    }
  };

  card.keep.addEventListener("click", () => void decide(true));
  card.kill.addEventListener("click", () => void decide(false));

  pendingCheckpoint = { settle: (outcome) => card.settle(outcome) };
  scrollToBottomIfFollowing(true);
}

/**
 * Let the attempt that is running finish, and skip the ones after it.
 *
 * Not a stop, and the composer's stop is still there for that. This one
 * keeps what has been measured: the attempt finishes and is recorded, the
 * write-up still runs over what happened, and only the attempts that
 * never started are lost. There is no way to take it back, because a run
 * told to wind down and then told to carry on is a run whose attempt
 * count nobody can state afterwards.
 */
async function endAfterAttempt(): Promise<void> {
  if (!sessionId) {
    return;
  }
  try {
    await stopAfterAttempt(sessionId);
  } catch (error) {
    appendError(describeError(error));
    scrollToBottomIfFollowing(true);
  }
}

/** Settle every card still on screen when a turn ends. */
function expirePendingApprovals(outcome: "expired" | "stopped" = "expired"): void {
  for (const pending of Array.from(pendingApprovals.values())) {
    pending.settle(outcome);
  }
  pendingApprovals.clear();
}

/**
 * Plain text with fenced code blocks and inline code pulled out. Everything
 * lands on the page through textContent, so nothing the model or a tool emits
 * can become markup.
 */
function renderRichText(target: HTMLElement, text: string): void {
  const parts = (text ?? "").split("```");
  parts.forEach((part, index) => {
    if (index % 2 === 1) {
      const newline = part.indexOf("\n");
      const first = newline === -1 ? part : part.slice(0, newline);
      const isLanguageTag = newline !== -1 && /^[A-Za-z0-9_+.-]*$/.test(first.trim());
      const body = isLanguageTag ? part.slice(newline + 1) : part;
      const block = el("pre", "code-block");
      const code = el("code");
      code.textContent = body.replace(/\n+$/, "");
      if (isLanguageTag && first.trim()) {
        block.dataset.lang = first.trim();
      }
      block.append(code);
      target.append(block);
      return;
    }
    const prose = parts.length > 1 ? part.replace(/^\n+|\n+$/g, "") : part;
    if (prose) {
      target.append(paragraph(prose));
    }
  });
  if (!target.childNodes.length) {
    target.append(paragraph(""));
  }
}

function paragraph(text: string): HTMLElement {
  const node = el("p", "para");
  text.split("`").forEach((segment, index) => {
    if (!segment) {
      return;
    }
    if (index % 2 === 1) {
      node.append(textNode("code", "inline-code", segment));
    } else {
      node.append(document.createTextNode(segment));
    }
  });
  return node;
}

/* ------------------------------------------------------------------ */
/* conversation search                                                 */
/*                                                                     */
/* Searching what you already said, by meaning. The vectors come from  */
/* a model on this machine and go into a file on this machine, and if  */
/* there is no such model the server says so rather than reaching for  */
/* one somewhere else. The rendering is in src/conversation-search.ts. */
/* ------------------------------------------------------------------ */

/** Long enough that typing a word does not fire three searches, short
 * enough that the list keeps up with the box. Each search costs one call
 * to the local model, so this is a real cost and not just a paint. */
const RECALL_DEBOUNCE_MS = 250;
/** Status is local SQLite state, but a sidebar still does not need to ask
 * more than four times a minute. Hidden tabs wait until they are visible. */
const RECALL_STATUS_REFRESH_MS = 15_000;

let recallTimer: number | undefined;
let recallStatusTimer: number | undefined;
/** Which query the last request was for, so a slow answer to an older
 * query cannot overwrite the newer one it arrived after. */
let recallInFlight = "";

function wireRecall(): void {
  dom.recallInput.addEventListener("input", () => {
    window.clearTimeout(recallTimer);
    const query = dom.recallInput.value;
    if (!query.trim()) {
      dom.recallResults.hidden = true;
      dom.recallResults.replaceChildren();
      return;
    }
    recallTimer = window.setTimeout(() => void runRecallSearch(query), RECALL_DEBOUNCE_MS);
  });
  // A scope is part of the query. Changing it re-asks rather than waiting
  // for the next keystroke, which would otherwise leave results on screen
  // that answer a different question from the one the select now states.
  dom.recallProject.addEventListener("change", () => {
    const query = dom.recallInput.value;
    if (query.trim()) {
      void runRecallSearch(query);
    }
  });
  recallStatusTimer ??= window.setInterval(() => {
    if (document.visibilityState === "visible") {
      void refreshRecallStatus();
    }
  }, RECALL_STATUS_REFRESH_MS);
}

/** Show or hide the search box, and say why when it is off. */
async function refreshRecallStatus(): Promise<void> {
  let status: RecallStatus;
  try {
    status = await recallStatus();
  } catch {
    // An older server has no such endpoint. Nothing to show and nothing
    // worth an error card for a feature the page can simply not offer.
    // The composer box goes with it: a tick that the server would answer
    // with a 404 is worse than no tick.
    dom.recall.hidden = true;
    dom.composerMemory.hidden = true;
    dom.useMemory.checked = false;
    return;
  }
  dom.recall.hidden = false;
  dom.recallStatus.textContent = summarize(status);
  dom.recallInput.disabled = !status.available;
  // Two conditions, and both have to hold. `memory` says the server was
  // built able to read the index into a turn, `available` says there is a
  // local embedder to read it with. Offering the box when either is false
  // would be offering a control that answers with an apology.
  const canRecall = status.memory && status.available;
  dom.composerMemory.hidden = !canRecall;
  if (!canRecall) {
    dom.useMemory.checked = false;
  }
}

async function runRecallSearch(query: string): Promise<void> {
  recallInFlight = query;
  try {
    const hits = coerceHits(await recallSearch(query, undefined, recallScope()));
    if (recallInFlight !== query) {
      return;
    }
    dom.recallResults.hidden = false;
    renderResults(document, dom.recallResults, hits, (id) => {
      const known = sessions.find((session) => session.id === id);
      void openSession(known ?? { id, title: "", updated_at: "" });
      closeSidebar();
    });
  } catch (error) {
    if (recallInFlight !== query) {
      return;
    }
    dom.recallResults.hidden = false;
    // The server's own words. A 503 here says which endpoint did not
    // answer and what to start, which "search failed" does not.
    renderNotice(document, dom.recallResults, describeError(error));
  }
}

/* ------------------------------------------------------------------ */
/* sessions                                                            */
/* ------------------------------------------------------------------ */

async function refreshSessions(): Promise<void> {
  try {
    sessions = await listSessions();
  } catch {
    // The sidebar is not worth an error card. The status pill already shows a
    // server that cannot be reached.
    sessions = [];
  }
  try {
    projects = await listProjects();
  } catch {
    // An older server has no such route. No projects is the honest answer
    // and the sidebar then reads exactly as it did before they existed.
    projects = [];
  }
  renderProjectOptions();
  renderSessions();

  // The "While you were away" card reads the same store. Refreshed here so it
  // catches up whenever the sidebar does, including after a turn feeds a new
  // conversation to the next pass.
  void dreamsView.refresh();

  // The server names a session from its first message, so the heading catches
  // up once the list has been read back.
  const active = sessions.find((session) => session.id === sessionId);
  if (active?.title) {
    setTitle(active.title);
  }
}

function renderSessions(): void {
  dom.sessionList.replaceChildren();

  if (!sessions.length) {
    const list = document.createElement("ul");
    list.className = "session-list";
    list.append(emptySessionRow(document));
    dom.sessionList.append(list);
    return;
  }

  const row = (session: SessionSummary) =>
    sessionRow(document, session, {
      active: session.id === sessionId,
      when: relativeTime(session.updated_at),
      onOpen: (chosen) => {
        void openSession(chosen);
        closeSidebar();
      },
      onDelete: (chosen) => void deleteSessionRow(chosen),
      projects,
      onMove: (chosen, projectId) => void moveSessionRow(chosen, projectId),
    });

  // With no projects this is one `ul` of rows and no headings, which is
  // what the sidebar was before any of this.
  dom.sessionList.append(
    ...projectGroups(document, projects, sessions, row, {
      onDeleteProject: (project) => void deleteProjectGroup(project),
    }),
  );
}

/**
 * File a conversation under a project, or take it out of one.
 *
 * No confirmation either way. Nothing about the conversation changes: its
 * messages, its title, its branch and delete behaviour are all as they
 * were, and the only thing a dialog could ask about is a label.
 */
async function moveSessionRow(session: SessionSummary, projectId: string | null): Promise<void> {
  try {
    await setSessionProject(session.id, projectId);
  } catch (error) {
    // The server's own words. A 409 says a turn is running on it, which is
    // the one case where this is refused.
    window.alert(`Could not move "${session.title || UNTITLED}": ${describeError(error)}`);
    return;
  }
  await refreshSessions();
}

/**
 * Remove a project. **This deletes no conversation**, which is why there is
 * no confirmation: the control's own tooltip says what happens, and what
 * happens is that a label goes away.
 */
async function deleteProjectGroup(project: ProjectSummary): Promise<void> {
  try {
    await deleteProject(project.id);
  } catch (error) {
    window.alert(`Could not delete "${project.name}": ${describeError(error)}`);
    return;
  }
  await refreshSessions();
}

/**
 * The search box's scope, or nothing for the whole history.
 *
 * Read at search time rather than remembered, so the select is the single
 * statement of what is being searched.
 */
function recallScope(): string | undefined {
  const chosen = dom.recallProject.value;
  return chosen ? chosen : undefined;
}

/**
 * Rebuild the search scope options from the current project list.
 *
 * The selection survives as long as its project does, because a list that
 * refreshes every few seconds must not keep resetting what somebody chose.
 * A project that has been deleted takes the selection back to everything,
 * which is the only honest place for it to land.
 */
function renderProjectOptions(): void {
  const chosen = dom.recallProject.value;
  dom.recallProject.replaceChildren();

  const all = document.createElement("option");
  all.value = "";
  all.textContent = "All conversations";
  dom.recallProject.append(all);

  for (const project of projects) {
    const option = document.createElement("option");
    option.value = project.id;
    // A project name is text a person typed. It goes on the page the way
    // every other name in this sidebar does.
    option.textContent = project.name;
    dom.recallProject.append(option);
  }

  dom.recallProject.value = projects.some((p) => p.id === chosen) ? chosen : "";
  // A select with one option is furniture.
  dom.recallProject.hidden = projects.length === 0;
}

/**
 * The row already got the person's confirmation. This is what happens once
 * they mean it: ask the server, then update the sidebar and, if the deleted
 * conversation was the open one, leave it the way closing a tab does rather
 * than showing a transcript that no longer has anywhere to send a reply.
 */
async function deleteSessionRow(session: SessionSummary): Promise<void> {
  try {
    await deleteSession(session.id);
  } catch (error) {
    window.alert(`Could not delete "${session.title || UNTITLED}": ${describeError(error)}`);
    return;
  }
  sessions = sessions.filter((s) => s.id !== session.id);
  renderSessions();
  if (session.id === sessionId) {
    startNewChat();
  }
}

/**
 * The server named the conversation that is open. Put the name on the page.
 *
 * The stream belongs to one session, so a `session_title` frame is always
 * about the one being shown. The row is rewritten in the local list and the
 * list is redrawn, which is what makes the sidebar catch up without a
 * reload and without a poll.
 *
 * The title is model output. It reaches the DOM through `setTitle` and
 * `renderSessions`, both of which assign `textContent`, and it must keep
 * doing so: this is a string a model wrote after reading the user's message
 * and its own answer.
 */
function renameSession(title: string): void {
  if (!sessionId || !title) {
    return;
  }
  const row = sessions.find((session) => session.id === sessionId);
  if (row) {
    row.title = title;
  }
  renderSessions();
  setTitle(title);
}

function markActiveSession(): void {
  for (const button of Array.from(dom.sessionList.querySelectorAll<HTMLButtonElement>(".session-button"))) {
    const active = button.dataset.id === sessionId;
    button.classList.toggle("is-active", active);
    if (active) {
      button.setAttribute("aria-current", "true");
    } else {
      button.removeAttribute("aria-current");
    }
  }
}

/** Put the selected conversation in the address bar, so a reload comes back
 * to it. `replaceState` when the URL already names this session, which is the
 * boot case: restoring what the URL asked for is not a navigation and should
 * not leave an extra entry behind for the back button to walk through.
 */
function rememberSessionInUrl(id: string | null): void {
  const next = searchForSession(window.location.search, id);
  if (next === window.location.search) {
    return;
  }
  const url = `${window.location.pathname}${next}${window.location.hash}`;
  window.history.pushState({ session: id }, "", url);
}

async function openSession(session: SessionSummary): Promise<void> {
  if (session.id === sessionId) {
    return;
  }
  rememberSessionInUrl(session.id);
  closeStream();
  resetTranscript();
  sessionId = session.id;
  setTitle(session.title || UNTITLED);
  markActiveSession();
  // Approval mode belongs to the session being opened, not to the one being
  // left. Until the server answers, the page shows the default.
  autoApprove = true;
  paintApprovalMode();
  void refreshApprovalMode();

  try {
    const transcript = await getSession(session.id);
    if (sessionId !== session.id) {
      return;
    }
    currentSessionAgent = transcript.agent ?? null;
    sessionConnection = transcript.connection ?? null;
    sessionConnectionModel = transcript.connection_model ?? null;
    paintConnectionSelect();
    agentsCache = null;
    updateAgentBadge(currentSessionAgent);
    if (!dom.agentsPane.hidden) {
      void agentsPaneView.refresh();
    }
    if (!dom.settingsPane.hidden) {
      void settingsPaneView.refreshSkills(sessionId);
    }
    if (!transcript.messages.length) {
      showEmptyState();
    } else {
      // A stored call is drawn as the live tool event is. Consecutive lines
      // share one group, and `appendMessage` starts a new one, so a call, an
      // answer and another call land in two groups, the same as live.
      // Markers go after the entry the server counted them to. Oldest
      // first, so two compactions in one conversation land in the order
      // they happened.
      const pending = [...transcript.compactions].sort((a, b) => a.after - b.after);
      const drawMarkersUpTo = (drawn: number) => {
        while (pending.length && pending[0].after <= drawn) {
          const record = pending.shift()!;
          closeActivityGroup();
          dom.transcript.append(
            compactionMarker(document, {
              messages: record.messages,
              tokens_before: record.tokens_before,
              tokens_after: record.tokens_after,
              summary: record.summary,
            }),
          );
        }
      };

      transcript.messages.forEach((message: Message, index: number) => {
        if (message.role === "tool") {
          appendActivity(activityLine(message.name, message.summary, message.phrase));
        } else {
          appendMessage(
            message.role,
            message.content,
            message.attachments?.map((file) => file.name),
          );
        }
        drawMarkersUpTo(index + 1);
      });
      // Anything counted past the last entry still belongs on the page: the
      // messages it covers may all have been rows this list does not draw.
      drawMarkersUpTo(Number.MAX_SAFE_INTEGER);
      // A replayed group is over by construction, so it shows its count.
      closeActivityGroup();
      // A reopened chat's answers name files too, and nothing else here asks
      // the workspace what it holds. Nothing is fresh against a snapshot this
      // session does not have, so this lists and links and opens no pane.
      void checkForProducedArtifacts(true);
    }
  } catch (error) {
    appendError(`Could not load this session: ${describeError(error)}`);
  }

  dom.scroller.scrollTop = dom.scroller.scrollHeight;
  dom.input.focus();
  await ensureStream(session.id, true);
}

function startNewChat(): void {
  closeStream();
  resetTranscript();
  rememberSessionInUrl(null);
  sessionId = null;
  currentSessionAgent = null;
  sessionConnection = currentSettings?.default_connection ?? null;
  sessionConnectionModel = null;
  paintConnectionSelect();
  agentsCache = null;
  updateAgentBadge(null);
  setTitle("New chat");
  markActiveSession();
  // A new chat starts from the default, which is on. Asking is a choice
  // made for one conversation, and it does not follow you into the next.
  autoApprove = true;
  paintApprovalMode();
  showEmptyState();
  setStatus("idle", "idle");
  if (!dom.agentsPane.hidden) {
    void agentsPaneView.refresh();
  }
}

function closeStream(): void {
  if (stream) {
    stream.close();
  }
  stream = null;
  streamSessionId = null;
  catchUp = null;
  lastSeq = -1;
}

function resetTranscript(): void {
  expirePendingApprovals();
  pendingApprovals.clear();
  dom.transcript.replaceChildren();
  answers.reset();
  closeActivityGroup();
  pendingTool = null;
  setTurnRunning(false);
  workingDepth = 0;
  updateWorking();
  dom.jump.hidden = true;
  // "This run wrote that" belongs to the conversation it happened in. Carrying
  // the marks into another session would claim a run wrote files it never
  // touched.
  forgetProducedArtifacts();
  // Same argument for the context meter: a token count measured on one
  // conversation says nothing about the next one.
  forgetContextReading();
}

/* ------------------------------------------------------------------ */
/* model settings                                                      */
/*                                                                      */
/* Settings live server-side (docs/DECISIONS.md, 2026-08-17): this      */
/* panel is a client for them, not a place that ships provider config   */
/* with every turn. Every read/write goes through GET/PUT               */
/* /api/settings; nothing here keeps its own copy of the API key.       */
/* ------------------------------------------------------------------ */

const SETTINGS_ENV_VARS: Record<string, string> = {
  provider: "ZORP_PROVIDER",
  base_url: "ZORP_BASE_URL",
  model: "ZORP_MODEL",
  api_key: "ZORP_API_KEY",
  max_tokens: "ZORP_MAX_TOKENS",
  speech_model: "ZORP_SPEECH_MODEL",
  speech_voice: "ZORP_SPEECH_VOICE",
};

type RightPane = "artifacts" | "settings" | "agents";

function openRightPane(type: RightPane): void {
  dom.artifacts.hidden = type !== "artifacts";
  dom.settingsPane.hidden = type !== "settings";
  dom.agentsPane.hidden = type !== "agents";

  dom.app.dataset.rightPane = type;
  if (type === "artifacts") {
    dom.app.dataset.artifacts = "open";
    delete dom.app.dataset.settings;
    delete dom.app.dataset.agents;
  } else if (type === "settings") {
    dom.app.dataset.settings = "open";
    delete dom.app.dataset.artifacts;
    delete dom.app.dataset.agents;
  } else if (type === "agents") {
    dom.app.dataset.agents = "open";
    delete dom.app.dataset.artifacts;
    delete dom.app.dataset.settings;
  }

  dom.artifactsBtn.setAttribute("aria-expanded", type === "artifacts" ? "true" : "false");
  dom.settingsBtn.setAttribute("aria-expanded", type === "settings" ? "true" : "false");
  dom.agentBtn.setAttribute("aria-expanded", type === "agents" ? "true" : "false");

  describeHandles();
}

function closeRightPane(): void {
  dom.artifacts.hidden = true;
  dom.settingsPane.hidden = true;
  dom.agentsPane.hidden = true;

  delete dom.app.dataset.rightPane;
  delete dom.app.dataset.artifacts;
  delete dom.app.dataset.settings;
  delete dom.app.dataset.agents;

  dom.artifactsBtn.setAttribute("aria-expanded", "false");
  dom.settingsBtn.setAttribute("aria-expanded", "false");
  dom.agentBtn.setAttribute("aria-expanded", "false");

  describeHandles();
}

function isRightPaneOpen(): boolean {
  return !dom.artifacts.hidden || !dom.settingsPane.hidden || !dom.agentsPane.hidden;
}

async function openSettings(section?: string): Promise<void> {
  openRightPane("settings");
  setSettingsResult("", null);
  await loadSettingsIntoForm();
  void refreshModelOptions();
  void settingsTryout.refresh();
  await settingsPaneView.refresh(sessionId);
  if (section) {
    settingsPaneView.scrollTo(section);
  }
}

function closeSettings(): void {
  if (dom.app.dataset.rightPane === "settings") {
    closeRightPane();
  }
}

async function openAgentsPane(): Promise<void> {
  openRightPane("agents");
  await agentsPaneView.refresh();
}

function closeAgentsPane(): void {
  if (dom.app.dataset.rightPane === "agents") {
    closeRightPane();
  }
}

function updateAgentBadge(agent: string | null): void {
  dom.agentBtnLabel.textContent = agent ?? "zorp";
  dom.agentBtn.title = agent ? `Agent: ${agent}` : "Agent: zorp (default)";
}

/* ------------------------------------------------------------------ */
/* workspace                                                           */
/*                                                                      */
/* Which directory the agent works in. Read on connect, shown in the    */
/* top bar, changed through the picker in src/workspace.ts.             */
/* ------------------------------------------------------------------ */

/** Read what the server is working in and paint the pill. */
async function refreshWorkspace(): Promise<void> {
  try {
    applyWorkspace(await getWorkspace());
  } catch {
    // The status pill already reports connectivity problems. A pill reading
    // "No workspace" because the server did not answer would be a claim
    // about the server rather than a report of one.
  }
}

function applyWorkspace(workspace: Workspace | null): void {
  currentWorkspace = workspace;
  const bar = workspaceBar(workspace);
  dom.workspaceBtnLabel.textContent = bar.label;
  dom.workspaceBtn.title = bar.title;
  dom.workspaceBtn.dataset.state = bar.set ? "configured" : "unconfigured";
  // The empty state names the directory, and it is drawn before this answer
  // arrives. Redraw it while it is the thing on screen, so a new chat does
  // not sit there naming the wrong place.
  if (dom.transcript.querySelector(".empty")) {
    showEmptyState();
  }
}

async function openWorkspacePicker(reason = ""): Promise<void> {
  await openSettings("workspace");
  await workspacePicker.open(reason);
}

function closeWorkspacePicker(): void {
  closeSettings();
  void refreshWorkspace();
}

/**
 * Ask the server what this build can do, and draw it.
 *
 * Once, on connect. Build features and the search environment do not change
 * while the page is open. Voice readiness can change, so the microphone asks
 * again before recording. A failure leaves the indicators where they started:
 * a capability that could not be confirmed is not one to advertise.
 */
async function refreshCapabilities(): Promise<void> {
  try {
    const capabilities = await getCapabilities();
    currentCapabilities = capabilities;
    applyCodeCapability(capabilities.code);
    renderSearchIndicator(searchIndicator, capabilities.web_search);
    renderSandboxIndicator(sandboxIndicator, capabilities.sandbox ?? null);
    // Absent from a server built before skills were reported, and `null`
    // and absent are both drawn as no pill. A count that appeared while
    // the answer was in flight would be a guess.
    renderSkillsIndicator(skills, capabilities.skills ?? null);
    // Prime the composer's `/` picker with the offered listing, so it works
    // before the pill is ever opened. Best effort and the same listing the
    // pill fetches; a failure leaves the picker empty, not broken.
    if ((capabilities.skills?.count ?? 0) > 0) {
      void fetchSkills()
        .then((listing) => {
          installedSkills = listing.skills;
        })
        .catch(() => {});
    }
    voiceInput.observe(capabilities.voice);
    speechPlayer.observe(capabilities.speech ?? null);
    updateReadAloudVisibility();
    // The settings dialog, if open, shows the speech pickers and whether the
    // chosen sandbox mode can run, which only the capabilities answer knows.
    if (currentSettings) {
      applySpeechToForm(currentSettings);
      applySandboxToForm(currentSettings);
    }
  } catch {
    renderSearchIndicator(searchIndicator, null);
    renderSandboxIndicator(sandboxIndicator, null);
    renderSkillsIndicator(skills, null);
    speechPlayer.observe(null);
    updateReadAloudVisibility();
  }
}

/**
 * The list behind the pill, fetched when somebody opens it.
 *
 * Not with the capabilities call, which every page load makes: a listing
 * carries every description on the machine and most sessions never open it.
 * Fetched each time it is opened rather than cached, because a skill can be
 * added to a directory while the page is sitting there.
 */
function wireSkills(): void {
  const close = () => {
    skills.panel.hidden = true;
    skills.button.setAttribute("aria-expanded", "false");
  };

  skills.button.addEventListener("click", () => {
    const opening = skills.panel.hidden;
    skills.panel.hidden = !opening;
    skills.button.setAttribute("aria-expanded", String(opening));
    if (!opening) {
      return;
    }
    void (async () => {
      try {
        // Two calls, and the second one is allowed to fail on its own. The
        // installed listing is the part that always has an answer; what is
        // live in a conversation needs a conversation, and an older server
        // has no such route at all. A page that lost the whole panel to
        // that would be worse than one that shows the half it has.
        const installed = await fetchSkills();
        // Keep the composer picker's offered list in step with the pill.
        installedSkills = installed.skills;
        let live: ActiveSkillListing | null = null;
        if (sessionId) {
          try {
            live = await fetchActiveSkills(sessionId);
          } catch {
            live = null;
          }
        }
        renderSkillsPanel(document, skills.panel, installed, live);
      } catch (error) {
        // The server's own words. A page that said "could not list skills"
        // would be hiding the reason it already has.
        renderSkillsPanel(document, skills.panel, {
          skills: [],
          warnings: [describeError(error)],
        });
      }
    })();
  });

  // A popover that only closes on its own toggle stays open forever.
  // `focusout` fires on every path away from it, mouse or keyboard, without
  // a document-wide listener to remember to remove.
  skills.root.addEventListener("focusout", (event) => {
    const next = (event as FocusEvent).relatedTarget as Node | null;
    if (!next || !skills.root.contains(next)) {
      close();
    }
  });
  skills.root.addEventListener("keydown", (event) => {
    if ((event as KeyboardEvent).key === "Escape") {
      close();
      skills.button.focus();
    }
  });
}

/** Refresh just the topbar badge and composer banner, without opening the panel. */
async function refreshSettingsBadge(): Promise<void> {
  try {
    const settings = await getSettings();
    currentSettings = settings;
    updateModelBadge(settings);
    updateComposerWarning(settings);
    if (sessionId === null) {
      sessionConnection = settings.default_connection ?? null;
    }
    paintConnectionSelect();
    // The one place first run is decided. This runs once, on connect, and
    // it is the only read that knows nothing has ever been configured
    // before the person is dropped in front of a composer that cannot send.
    maybeStartOnboarding(settings);
  } catch {
    // The status pill already reports connectivity problems; a stale model
    // badge on top of that is not worth an error card of its own.
  }
}

async function loadSettingsIntoForm(): Promise<void> {
  try {
    const settings = await getSettings();
    currentSettings = settings;
    applySettingsToForm(settings);
    updateModelBadge(settings);
    updateComposerWarning(settings);
  } catch (error) {
    setSettingsResult(`Could not load settings: ${describeError(error)}`, "fail");
  }
}

function applySettingsToForm(settings: Settings): void {
  const name = presetFor(settings.provider, settings.base_url);
  dom.settingsPreset.value = name;
  dom.settingsBaseUrl.value = settings.base_url;
  dom.settingsBaseUrlSource.textContent = sourceLabel("base_url", settings.base_url_source);
  setModelValue(settings.model);
  dom.settingsModelSource.textContent = sourceLabel("model", settings.model_source);
  dom.settingsApiKey.value = "";
  dom.settingsApiKey.placeholder = settings.has_api_key
    ? "leave blank to keep the current key"
    : "leave blank if this endpoint needs no key";
  dom.settingsApiKeySource.textContent = settings.has_api_key
    ? sourceLabel("api_key", settings.api_key_source)
    : "";
  applySpeechToForm(settings);
  applySandboxToForm(settings);
  updateApiKeyVisibility(name);
  renderDial();
  loadConnectionDraft(settings);
}

/**
 * Where the open conversation runs: a saved connection id and the model
 * picked there, both null for the main model. Read from the session row
 * when a conversation opens, and the default connection for a new one.
 */
let sessionConnection: string | null = null;
let sessionConnectionModel: string | null = null;

/** The pair a turn carries, sent with every message once connections exist. */
function turnConnection(): { connection: string; model: string } | undefined {
  if ((currentSettings?.connections ?? []).length === 0 && sessionConnection === null) {
    return undefined;
  }
  return { connection: sessionConnection ?? "", model: sessionConnectionModel ?? "" };
}

function paintConnectionSelect(): void {
  const list = currentSettings?.connections ?? [];
  dom.composerConnection.hidden = list.length === 0;
  fillConnectionSelect(document, dom.connectionSelect, list, currentSettings?.model ?? "", sessionConnection);
}

/** The connections section's unsaved edits. */
let connectionDraft: ModelConnection[] = [];
let connectionDraftDefault: string | null = null;
let connectionDraftKeys: Record<string, string> = {};

function loadConnectionDraft(settings: Settings): void {
  connectionDraft = (settings.connections ?? []).map((c) => ({ ...c }));
  connectionDraftDefault = settings.default_connection ?? null;
  connectionDraftKeys = {};
  renderConnections();
  paintConnectionSelect();
}

function renderConnections(): void {
  renderConnectionRows(document, dom.settingsConnectionRows, connectionDraft, connectionDraftDefault, {
    change: (i, next) => {
      connectionDraft[i] = next;
    },
    key: (id, key) => {
      connectionDraftKeys[id] = key;
    },
    makeDefault: (id) => {
      connectionDraftDefault = id;
    },
    remove: (i) => {
      const [gone] = connectionDraft.splice(i, 1);
      if (gone && connectionDraftDefault === gone.id) {
        connectionDraftDefault = null;
      }
      if (gone) {
        delete connectionDraftKeys[gone.id];
      }
      renderConnections();
    },
  });
}

async function saveConnections(): Promise<void> {
  // Only keys somebody typed are sent; an untouched field keeps the saved one.
  const keys = Object.fromEntries(
    Object.entries(connectionDraftKeys).filter(([, key]) => key.trim() !== ""),
  );
  try {
    const settings = await putSettings({
      connections: connectionDraft.map(({ has_api_key: _, ...rest }) => rest),
      default_connection: connectionDraftDefault ?? "",
      connection_keys: Object.keys(keys).length > 0 ? keys : undefined,
    });
    currentSettings = settings;
    loadConnectionDraft(settings);
    dom.settingsConnectionResult.textContent = "Saved.";
    dom.settingsConnectionResult.dataset.state = "ok";
  } catch (error) {
    dom.settingsConnectionResult.textContent = describeError(error);
    dom.settingsConnectionResult.dataset.state = "fail";
  }
}

/** The dial as the current settings hold it. */
function currentDial(): DialSlot[] {
  return currentSettings?.dial ?? [];
}

/** Draw the speed-dial rows and wire their controls. */
function renderDial(): void {
  renderDialRows(document, dom.settingsDialRows, currentDial(), {
    useCurrent: (n, label) => {
      // Copy whatever the Model section currently shows into slot n, keeping
      // the label the row shows now (passed through from its own input rather
      // than read by position). No key: the slot type has no field for one.
      const slot: DialSlot = {
        slot: n,
        label: label.trim() || undefined,
        provider: preset(dom.settingsPreset.value).provider,
        base_url: dom.settingsBaseUrl.value.trim(),
        model: currentModelValue(),
        max_tokens: currentSettings?.max_tokens ?? undefined,
      };
      void saveDial(upsertSlot(currentDial(), slot));
    },
    clear: (n) => void saveDial(currentDial().filter((s) => s.slot !== n)),
    relabel: (n, label) => {
      const trimmed = label.trim();
      const existing = slotByNumber(currentDial(), n);
      // A label on an empty slot is kept so "Use current model" can fill the
      // model under it later; an empty label on an empty slot is nothing.
      if (!existing && trimmed === "") {
        return;
      }
      const slot: DialSlot = { ...(existing ?? { slot: n }), slot: n, label: trimmed || undefined };
      // A relabel needs no repaint: the input already shows the new text, and
      // repainting after the async save would wipe out a label the person has
      // since started typing in another row and drop their focus.
      void saveDial(upsertSlot(currentDial(), slot), false);
    },
  });
}

/** Replace or add a slot by its number, keeping the list sorted. */
function upsertSlot(dial: DialSlot[], slot: DialSlot): DialSlot[] {
  const rest = dial.filter((s) => s.slot !== slot.slot);
  return [...rest, slot].sort((a, b) => a.slot - b.slot);
}

/**
 * Persist the whole dial. The state is always updated from the server's
 * answer; the table is repainted only when `rerender` is set, because a
 * repaint during a label edit would clobber what the person is typing.
 */
async function saveDial(dial: DialSlot[], rerender = true): Promise<void> {
  try {
    const settings = await putSettings({ dial });
    currentSettings = settings;
    if (rerender) {
      renderDial();
    }
    setDialResult("Saved.", "ok");
  } catch (error) {
    setDialResult(describeError(error), "fail");
  }
}

function setDialResult(text: string, state: "ok" | "fail"): void {
  dom.settingsDialResult.textContent = text;
  dom.settingsDialResult.dataset.state = state;
}

/**
 * Switch to the model parked in slot `n`, from anywhere on the page. A press
 * is an ordinary settings save of the slot's model fields and nothing more;
 * the next turn reads the new model the way it reads any saved model. The
 * pill repaints and flashes the slot number so the press is confirmed.
 * A digit with no model behind it does nothing and says nothing.
 */
async function pressDial(n: number): Promise<void> {
  const slot = slotByNumber(currentDial(), n);
  if (!slotIsSet(slot)) {
    return;
  }
  // An agent's model wins: a flavor sits above the saved file in the chain,
  // so under an agent that sets `model` a press would write a file this
  // conversation will not read. Do nothing there rather than flash a switch
  // that will not take effect. The listing is fetched only when an agent is
  // active (the uncommon case), and an agent with no model of its own leaves
  // the dial working. A fetch that fails falls through to the save, because
  // the chain still resolves the file below the flavor whatever we did here.
  if (currentSessionAgent) {
    try {
      if (!agentsCache) {
        agentsCache = await fetchAgents();
      }
      const active = agentsCache.agents.find((a) => a.name === currentSessionAgent);
      if (active?.model) {
        flashDialSlot(n, `${currentSessionAgent} sets the model`);
        return;
      }
    } catch {
      // Fall through and save.
    }
  }
  try {
    const settings = await putSettings(slotFields(slot));
    currentSettings = settings;
    applySettingsToForm(settings);
    updateModelBadge(settings);
    flashDialSlot(n, slotName(slot));
  } catch (error) {
    appendError(describeError(error));
  }
}

let dialFlashTimer: ReturnType<typeof setTimeout> | null = null;

/** Briefly show the pressed slot number beside the model name on the pill. */
function flashDialSlot(n: number, name: string): void {
  dom.modelBtnLabel.textContent = `${n}: ${name}`;
  if (dialFlashTimer !== null) {
    clearTimeout(dialFlashTimer);
  }
  dialFlashTimer = setTimeout(() => {
    dialFlashTimer = null;
    if (currentSettings) {
      updateModelBadge(currentSettings);
    }
  }, 1400);
}

/**
 * Fill the speech model and voice pickers. The voice list comes from the
 * capabilities answer (the model's own `/api/show`), with the configured
 * voice kept selectable even when the list has not arrived yet.
 */
function applySpeechToForm(settings: Settings): void {
  dom.settingsSpeechModel.value =
    settings.speech_model_source === "default" ? "" : settings.speech_model;
  dom.settingsSpeechModel.placeholder = settings.speech_model || "phonon";
  dom.settingsSpeechModelSource.textContent = sourceLabel("speech_model", settings.speech_model_source);
  dom.settingsSpeechVoiceSource.textContent = sourceLabel("speech_voice", settings.speech_voice_source);

  const speech = currentCapabilities?.speech ?? null;
  const voices = speech?.voices ?? [];
  const chosen = settings.speech_voice;
  dom.settingsSpeechVoice.replaceChildren();
  const option = (value: string, text: string) => {
    const opt = document.createElement("option");
    opt.value = value;
    opt.textContent = text;
    return opt;
  };
  // The default voice is always offered, then whatever the model reported.
  const seen = new Set<string>();
  for (const voice of ["default", ...voices, chosen]) {
    if (!voice || seen.has(voice)) continue;
    seen.add(voice);
    dom.settingsSpeechVoice.append(option(voice, voice));
  }
  dom.settingsSpeechVoice.value = chosen || "default";

  if (speech && !speech.available) {
    dom.settingsSpeechHint.hidden = false;
    dom.settingsSpeechHint.textContent = speech.detail;
  } else if (speech && (!speech.runtime_reachable || !speech.model_present)) {
    dom.settingsSpeechHint.hidden = false;
    dom.settingsSpeechHint.textContent = speech.detail;
  } else {
    dom.settingsSpeechHint.hidden = true;
    dom.settingsSpeechHint.textContent = "";
  }
}

/**
 * Reflect the resolved sandbox mode. A mode set through `ZORP_SANDBOX` wins
 * server-side, so the picker is disabled and says so rather than letting the
 * browser appear to override the environment.
 */
function applySandboxToForm(settings: Settings): void {
  dom.settingsSandbox.value = settings.sandbox || "off";
  dom.settingsSandboxSource.textContent = sourceLabel("sandbox", settings.sandbox_source);
  const fromEnv = settings.sandbox_source === "env";
  dom.settingsSandbox.disabled = fromEnv;
  const caps = currentCapabilities?.sandbox;
  if (fromEnv) {
    dom.settingsSandboxHint.hidden = false;
    dom.settingsSandboxHint.textContent = "Set by ZORP_SANDBOX; unset it to choose here.";
  } else if (caps && settings.sandbox !== "off" && !caps.available) {
    // The server observed that srt cannot run the chosen mode; a command
    // under it will refuse, so say so here rather than at command time.
    dom.settingsSandboxHint.hidden = false;
    dom.settingsSandboxHint.textContent = `This mode cannot run: ${caps.detail}.`;
  } else {
    dom.settingsSandboxHint.hidden = true;
    dom.settingsSandboxHint.textContent = "";
  }
}

function sourceLabel(field: string, source: SettingsSource): string {
  if (source === "ui") {
    return "saved";
  }
  if (source === "env") {
    return `from ${SETTINGS_ENV_VARS[field] ?? "the environment"}`;
  }
  return "default";
}

function applyPreset(name: string): void {
  if (name !== "custom") {
    dom.settingsBaseUrl.value = preset(name).baseUrl;
  }
  updateApiKeyVisibility(name);
  void refreshModelOptions();
}

function updateApiKeyVisibility(name: string): void {
  dom.settingsApiKeyField.hidden = !preset(name).needsKey;
}

function setModelValue(model: string): void {
  dom.settingsModelText.value = model;
  const hasOption = Array.from(dom.settingsModelSelect.options).some((option) => option.value === model);
  if (hasOption) {
    dom.settingsModelSelect.value = model;
  }
}

/** Whichever of the select or the free-text fallback is currently showing. */
function currentModelValue(): string {
  return dom.settingsModelSelect.hidden
    ? dom.settingsModelText.value.trim()
    : dom.settingsModelSelect.value;
}

/**
 * Populate the model `<select>` from `GET /api/settings/models`, falling
 * back to the free-text field when listing fails or comes back empty. That
 * endpoint is always 200, so "fails" here means a thrown network error, not
 * the normal "Ollama is not running" case, which comes back as `error` set
 * on an otherwise successful response.
 */
async function refreshModelOptions(): Promise<void> {
  const baseUrl = dom.settingsBaseUrl.value.trim();
  const currentModel = currentModelValue() || currentSettings?.model || "";
  if (!baseUrl) {
    showModelFallback("Enter a base URL to list models.");
    return;
  }
  dom.settingsRefreshModels.disabled = true;
  dom.settingsRefreshModels.textContent = "Listing…";
  try {
    // A key typed but not yet saved goes along, so a protected endpoint
    // (oMLX with --api-key) can list before the first save. Blank means
    // "use whatever key the server has stored".
    const { models, error } = await listModels(baseUrl, dom.settingsApiKey.value || undefined);
    if (models.length === 0) {
      showModelFallback(error ?? "No models were returned.");
      return;
    }
    dom.settingsModelSelect.replaceChildren();
    for (const id of models) {
      dom.settingsModelSelect.append(modelOption(id));
    }
    if (currentModel && !models.includes(currentModel)) {
      dom.settingsModelSelect.append(modelOption(currentModel));
    }
    dom.settingsModelSelect.value = currentModel || models[0];
    dom.settingsModelSelect.hidden = false;
    dom.settingsModelText.hidden = true;
    dom.settingsModelHint.hidden = true;
  } catch (error) {
    showModelFallback(describeError(error));
  } finally {
    dom.settingsRefreshModels.disabled = false;
    dom.settingsRefreshModels.textContent = "Refresh models";
  }
}

function modelOption(id: string): HTMLOptionElement {
  const option = document.createElement("option");
  option.value = id;
  option.textContent = id;
  return option;
}

function showModelFallback(reason: string): void {
  dom.settingsModelSelect.hidden = true;
  dom.settingsModelText.hidden = false;
  if (!dom.settingsModelText.value && currentSettings) {
    dom.settingsModelText.value = currentSettings.model;
  }
  dom.settingsModelHint.hidden = false;
  dom.settingsModelHint.textContent = reason;
}

/** What the form currently says, shaped as a `PUT /api/settings` body. */
function formToUpdate(): SettingsUpdate {
  const update: SettingsUpdate = {
    provider: preset(dom.settingsPreset.value).provider,
    base_url: dom.settingsBaseUrl.value.trim(),
    model: currentModelValue(),
  };
  const apiKey = dom.settingsApiKey.value;
  if (apiKey) {
    update.api_key = apiKey;
  }
  // Always sent, so clearing the field back to empty resets to the default.
  update.speech_model = dom.settingsSpeechModel.value.trim();
  update.speech_voice = dom.settingsSpeechVoice.value;
  // Only when the browser owns the value: a mode set through ZORP_SANDBOX is
  // shown disabled, and sending it back would try to override the
  // environment the server reads live.
  if (!dom.settingsSandbox.disabled) {
    update.sandbox = dom.settingsSandbox.value;
  }
  return update;
}

async function saveSettings(): Promise<void> {
  dom.settingsSave.disabled = true;
  setSettingsResult("Saving…", null);
  try {
    const settings = await putSettings(formToUpdate());
    currentSettings = settings;
    applySettingsToForm(settings);
    updateModelBadge(settings);
    updateComposerWarning(settings);
    setSettingsResult("Saved.", "ok");
    // The key just saved may be the one a protected endpoint was waiting
    // for, so try the listing again with it.
    void refreshModelOptions();
    // A save that worked leaves nothing to read, so the dialog goes away.
    // A save that failed keeps it open, because the message on it is the
    // only place the reason is said.
    closeSettings();
  } catch (error) {
    setSettingsResult(`Could not save: ${describeError(error)}`, "fail");
  } finally {
    dom.settingsSave.disabled = false;
  }
}

/**
 * Test what is on screen, without saving it. The base URL in the form goes
 * along on the request, so an address that turns out to be wrong is never
 * written anywhere and whatever was saved before is still saved after.
 */
async function runConnectionTest(): Promise<void> {
  dom.settingsTest.disabled = true;
  setSettingsResult("Testing…", null);
  try {
    const result = await testConnection(
      dom.settingsBaseUrl.value.trim(),
      dom.settingsApiKey.value || undefined,
    );
    if (result.ok) {
      setSettingsResult("Connected.", "ok");
    } else {
      setSettingsResult(result.reason ?? "The endpoint did not answer.", "fail");
    }
  } catch (error) {
    setSettingsResult(describeError(error), "fail");
  } finally {
    dom.settingsTest.disabled = false;
  }
}

function setSettingsResult(text: string, state: "ok" | "fail" | null): void {
  dom.settingsResult.textContent = text;
  if (state) {
    dom.settingsResult.dataset.state = state;
  } else {
    delete dom.settingsResult.dataset.state;
  }
}

function updateModelBadge(settings: Settings): void {
  if (!settings.configured) {
    dom.modelBtn.dataset.state = "unconfigured";
    dom.modelBtnLabel.textContent = "Not configured";
    return;
  }
  dom.modelBtn.dataset.state = "configured";
  dom.modelBtnLabel.textContent = settings.model;
}

/** The whole point of this feature: say so before the first message dies. */
function updateComposerWarning(settings: Settings): void {
  dom.composerWarning.hidden = settings.configured;
}

/* ------------------------------------------------------------------ */
/* first run                                                           */
/*                                                                      */
/* A guided way into the settings above, shown only when the server     */
/* reports that nothing has ever been configured. It writes through the */
/* same PUT /api/settings and holds no settings of its own. See         */
/* src/onboarding.ts for the rules, and docs/DECISIONS.md (2026-09-01). */
/* ------------------------------------------------------------------ */

type OnboardStep = "workspace" | "start" | "provider" | "key" | "model" | "done";

/** Remembered so a dismissal survives a reload. A person who said no to
 * this once should not be asked again every time they open the page.
 *
 * The name carries a version because the flow gained a step it did not have
 * when the first browsers dismissed it. A dismissal is a person saying no to
 * what they were shown, and they were never shown the workspace step, so the
 * old flag is not an answer to the question this flow now asks. */
const ONBOARD_DISMISSED = "zorp.onboarding.dismissed.v2";

/** Which preset is being set up. Empty until the provider step answers. */
let onboardPreset = "";
/**
 * The key typed on the key step, held only until the save that sends it.
 *
 * The same exposure the settings panel's field already has and no more: it
 * is cleared on the way out and on a successful save, and nothing reads it
 * back from the server, because the server never sends it back.
 */
let onboardKey = "";

/**
 * Open the flow, unless the server is already configured or this browser
 * has been through it.
 *
 * `shouldOnboard` reads the server's own provenance fields, so an operator
 * who exported `ZORP_BASE_URL` is never shown setup for work they did.
 *
 * A missing workspace opens it too, and not only a missing model. The two
 * are set in different places and either one alone leaves the agent unable
 * to do the thing it was opened for: an operator who exported a model but
 * never picked a directory would otherwise be dropped in front of a
 * composer that runs every tool call in whatever the server was started in.
 * The workspace is read before this, so a configured one is known by now.
 */
function maybeStartOnboarding(settings: Settings): void {
  if (!shouldOnboard(settings, currentWorkspace?.configured === true) || onboardingDismissed()) {
    return;
  }
  openOnboarding();
}

function onboardingDismissed(): boolean {
  try {
    return layoutStorage?.getItem(ONBOARD_DISMISSED) === "1";
  } catch {
    return false;
  }
}

function rememberOnboardingDismissed(): void {
  try {
    layoutStorage?.setItem(ONBOARD_DISMISSED, "1");
  } catch {
    // A browser that will not store this is a browser that asks again. The
    // flow is skippable in one click, so that is a small enough cost.
  }
}

/**
 * Open at the workspace step unless there already is one.
 *
 * First, and not out of tidiness: a model with nowhere to work is useless,
 * and the alternative to asking is an agent writing into whatever directory
 * the server happened to start in. A server that already has one skips
 * straight to the model, exactly as a server with good settings skips this
 * flow altogether.
 */
function openOnboarding(): void {
  renderOnboardProviders();
  if (currentWorkspace?.configured) {
    showOnboardStep("start");
  } else {
    showOnboardStep("workspace");
    void onboardWorkspacePicker.open();
  }
  dom.onboardOverlay.hidden = false;
}

/** Every way out remembers, including the close button and Escape. */
function closeOnboarding(): void {
  dom.onboardOverlay.hidden = true;
  dom.onboardKey.value = "";
  onboardKey = "";
  rememberOnboardingDismissed();
}

function showOnboardStep(step: OnboardStep): void {
  dom.onboardStepWorkspace.hidden = step !== "workspace";
  dom.onboardStepStart.hidden = step !== "start";
  dom.onboardStepProvider.hidden = step !== "provider";
  dom.onboardStepKey.hidden = step !== "key";
  dom.onboardStepModel.hidden = step !== "model";
  dom.onboardStepDone.hidden = step !== "done";
}

/** The provider step, drawn from the same table the settings panel uses. */
function renderOnboardProviders(): void {
  dom.onboardProviders.replaceChildren();
  for (const [name, config] of Object.entries(PRESET_DEFAULTS)) {
    const button = el("button", "onboard-provider") as HTMLButtonElement;
    button.type = "button";
    button.append(
      textNode("span", "onboard-provider-label", config.label),
      textNode("span", "onboard-provider-summary", config.summary),
    );
    button.addEventListener("click", () => chooseOnboardProvider(name));
    dom.onboardProviders.append(button);
  }
}

function chooseOnboardProvider(name: string): void {
  // The flow knows a handful of endpoints. Anything else is what the
  // settings panel is for, and a second base URL field here would be a
  // second copy of that form to keep in step with this one.
  if (name === "custom") {
    closeOnboarding();
    void openSettings();
    return;
  }
  onboardPreset = name;
  onboardKey = "";
  dom.onboardKey.value = "";
  setOnboardResult(dom.onboardKeyResult, "", null);
  if (preset(name).needsKey) {
    showOnboardKeyStep();
    return;
  }
  showOnboardStep("model");
  void loadOnboardModels();
}

function showOnboardKeyStep(): void {
  const config = preset(onboardPreset);
  dom.onboardKeyLead.textContent = config.keyUrl
    ? `${config.label} needs an API key. Make one, paste it here, and it goes to the zorp server on this machine.`
    : `${config.label} needs a key only if you started it with one. Leave this blank otherwise.`;
  if (config.keyUrl) {
    dom.onboardKeyLink.hidden = false;
    dom.onboardKeyLink.href = config.keyUrl;
    dom.onboardKeyLink.textContent = `Create a key at ${config.keyUrl}`;
  } else {
    dom.onboardKeyLink.hidden = true;
    dom.onboardKeyLink.removeAttribute("href");
    dom.onboardKeyLink.textContent = "";
  }
  showOnboardStep("key");
  dom.onboardKey.focus();
}

/**
 * List what the chosen provider serves and draw it grouped.
 *
 * The key typed a step ago rides along, exactly as the settings panel's
 * listing does, because a protected endpoint answers a listing with a 401
 * without it. A listing that comes back empty or fails is not an error
 * here: it falls back to a free-text model field, which is the only thing
 * that works for a provider whose listing needs a header this proxy does
 * not send.
 */
async function loadOnboardModels(): Promise<void> {
  const config = preset(onboardPreset);
  dom.onboardModelLead.textContent = `Asking ${config.label} what it serves...`;
  dom.onboardModels.replaceChildren();
  // Drawn before the listing answers, so it is there whether the list or
  // the free-text fallback ends up under it.
  renderContextNote(document, dom.onboardModelNote, onboardPreset);
  dom.onboardModelTextField.hidden = true;
  dom.onboardModelNext.disabled = true;
  setOnboardResult(dom.onboardModelResult, "", null);
  try {
    const listing = await listModels(config.baseUrl, onboardKey || undefined);
    // An older server answers with ids and no details. Ids alone still
    // list; they just carry no price, which is the honest reading of a
    // server that did not send one.
    const details: ModelDetail[] =
      listing.details.length > 0 ? listing.details : listing.models.map((id) => ({ id }));
    const automatic = automaticChoices(onboardPreset, details);
    const groups: ChoiceGroup[] = automatic
      ? [automatic, ...modelGroups(details, automatic.choices.map((choice) => choice.id))]
      : modelGroups(details);
    const drawn = renderModelGroups(
      document,
      dom.onboardModels,
      groups,
      currentSettings?.model ?? "",
    );
    if (drawn === 0) {
      showOnboardModelFallback(listing.error ?? "That endpoint listed no models.");
      return;
    }
    dom.onboardModelLead.textContent =
      "Pick one to start with. The model button in the top bar changes it later.";
    dom.onboardModelNext.disabled = false;
  } catch (error) {
    showOnboardModelFallback(describeError(error));
  }
}

function showOnboardModelFallback(reason: string): void {
  dom.onboardModels.replaceChildren();
  dom.onboardModelTextField.hidden = false;
  dom.onboardModelLead.textContent = "Type the name of the model to use.";
  setOnboardResult(dom.onboardModelResult, reason, "fail");
  dom.onboardModelNext.disabled = false;
}

/** Whichever of the list or the free-text fallback is showing. */
function onboardModelValue(): string {
  if (!dom.onboardModelTextField.hidden) {
    return dom.onboardModelText.value.trim();
  }
  return dom.onboardModels.querySelector<HTMLInputElement>("input:checked")?.value ?? "";
}

async function saveOnboarding(): Promise<void> {
  const model = onboardModelValue();
  if (!model) {
    setOnboardResult(dom.onboardModelResult, "Pick a model first.", "fail");
    return;
  }
  const config = preset(onboardPreset);
  const update: SettingsUpdate = {
    provider: config.provider,
    base_url: config.baseUrl,
    model,
  };
  if (onboardKey) {
    update.api_key = onboardKey;
  }
  dom.onboardModelNext.disabled = true;
  setOnboardResult(dom.onboardModelResult, "Saving...", null);
  try {
    const settings = await putSettings(update);
    currentSettings = settings;
    updateModelBadge(settings);
    updateComposerWarning(settings);
    applySettingsToForm(settings);
    onboardKey = "";
    dom.onboardKey.value = "";
    showOnboardStep("done");
    await checkOnboarding(settings);
  } catch (error) {
    setOnboardResult(dom.onboardModelResult, `Could not save: ${describeError(error)}`, "fail");
  } finally {
    dom.onboardModelNext.disabled = false;
  }
}

/**
 * Spend one tiny completion saying whether this works.
 *
 * Better here than on the first real message. A wrong key or a model the
 * account cannot call reads as a broken product when it surfaces mid
 * answer, and as a typo when it surfaces on a setup screen.
 */
async function checkOnboarding(settings: Settings): Promise<void> {
  dom.onboardDoneLead.textContent = `Saved. ${settings.model}, through ${preset(onboardPreset).label}.`;
  setOnboardResult(dom.onboardDoneResult, "Checking that it answers...", null);
  try {
    const result = await testConnection();
    if (result.ok) {
      setOnboardResult(dom.onboardDoneResult, "It answered. You are set up.", "ok");
      // Answering is not the same as driving the agent, so offer the test.
      void onboardTryout.refresh();
      return;
    }
    setOnboardResult(
      dom.onboardDoneResult,
      `Saved, but the check did not pass: ${result.reason ?? "the endpoint did not answer."}`,
      "fail",
    );
  } catch (error) {
    setOnboardResult(
      dom.onboardDoneResult,
      `Saved, but the check did not pass: ${describeError(error)}`,
      "fail",
    );
  }
}

function setOnboardResult(node: HTMLElement, text: string, state: "ok" | "fail" | null): void {
  node.textContent = text;
  if (state) {
    node.dataset.state = state;
  } else {
    delete node.dataset.state;
  }
}

/* ------------------------------------------------------------------ */
/* empty state, status, small helpers                                  */
/* ------------------------------------------------------------------ */

function showEmptyState(): void {
  clearEmptyState();
  const panel = el("div", "empty");
  panel.append(
    textNode("div", "empty-mark", "zorp"),
    textNode("p", "empty-lead", "Ask for something in this workspace and watch it happen."),
  );

  const list = el("ul", "empty-list");
  for (const line of [
    "Every tool the agent runs shows up here as it runs.",
    autoApprove
      ? "Auto mode is on for this chat: tools run without asking, after a safety check."
      : "Anything that changes your machine stops for your approval first.",
    currentWorkspace?.path
      ? `The agent works in ${currentWorkspace.path} and nowhere else.`
      : "No workspace is set yet, so there is nowhere for the agent to work.",
  ]) {
    list.append(textNode("li", "", line));
  }
  panel.append(list);
  dom.transcript.append(panel);
}

function clearEmptyState(): void {
  dom.transcript.querySelector(".empty")?.remove();
}

function setTitle(title: string): void {
  dom.title.textContent = title;
}

function setStatus(state: "idle" | "wait" | "live", text: string): void {
  dom.status.dataset.state = state;
  dom.statusText.textContent = text;
}

/**
 * Bring the sessions back, whichever way they went away.
 *
 * There are two of those and one button for both. On a phone the sidebar is
 * a drawer held by a class; on a wide window it is a grid column held by a
 * dataset key. Undoing only the one that applies would leave the other
 * waiting to surprise somebody who resized their window.
 */
function showSidebar(): void {
  dom.app.classList.add("sidebar-open");
  setSidebarCollapsed(dom.app, false, dom.menu);
  saveCollapsed(layoutStorage, false);
  describeHandles();
}

/**
 * Put them away.
 *
 * On a narrow window this shuts the drawer and stops there, because down
 * there the drawer being shut is the resting state and remembering it as a
 * collapse would hide the sidebar on the next wide window too.
 */
function hideSidebar(): void {
  closeSidebar();
  if (!isNarrow()) {
    setSidebarCollapsed(dom.app, true, dom.menu);
    saveCollapsed(layoutStorage, true);
    describeHandles();
  }
}

/** Shut the drawer and nothing else. What picking a session should do. */
function closeSidebar(): void {
  dom.app.classList.remove("sidebar-open");
}

/** Whether the stylesheet has the sidebar as a drawer rather than a column. */
function isNarrow(): boolean {
  return typeof window.matchMedia === "function"
    ? window.matchMedia("(max-width: 820px)").matches
    : false;
}

function isNearBottom(): boolean {
  const distance = dom.scroller.scrollHeight - dom.scroller.scrollTop - dom.scroller.clientHeight;
  return distance <= STICK_TO_BOTTOM_PX;
}

function scrollToBottomIfFollowing(following: boolean): void {
  if (following) {
    dom.scroller.scrollTop = dom.scroller.scrollHeight;
    dom.jump.hidden = true;
  } else {
    dom.jump.hidden = false;
  }
}

function autoGrowInput(): void {
  dom.input.style.height = "auto";
  dom.input.style.height = `${Math.min(dom.input.scrollHeight, 220)}px`;
}

function describeError(error: unknown): string {
  if (error instanceof ApiError) {
    return error.status ? `${error.message} (HTTP ${error.status})` : error.message;
  }
  if (error instanceof Error) {
    return error.message;
  }
  return String(error);
}

function relativeTime(value: string): string {
  const then = Date.parse(value);
  if (Number.isNaN(then)) {
    return value ?? "";
  }
  const seconds = Math.max(0, (Date.now() - then) / 1000);
  if (seconds < 60) {
    return "just now";
  }
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) {
    return `${minutes}m ago`;
  }
  const hours = Math.floor(minutes / 60);
  if (hours < 24) {
    return `${hours}h ago`;
  }
  const days = Math.floor(hours / 24);
  if (days < 7) {
    return `${days}d ago`;
  }
  return new Date(then).toLocaleDateString();
}

function prefersReducedMotion(): boolean {
  return window.matchMedia("(prefers-reduced-motion: reduce)").matches;
}

function pick<T>(values: readonly T[]): T {
  return values[Math.floor(Math.random() * values.length)];
}

function delay(ms: number): Promise<void> {
  return new Promise((resolve) => window.setTimeout(resolve, ms));
}

function el(tag: string, className = ""): HTMLElement {
  const node = document.createElement(tag);
  if (className) {
    node.className = className;
  }
  return node;
}

function textNode(tag: string, className: string, text: string): HTMLElement {
  const node = el(tag, className);
  node.textContent = text;
  return node;
}

function mono(className: string, text: string): HTMLElement {
  return textNode("span", className, text);
}

/** Two inline icons, drawn rather than pulled from an icon font. */
function glyph(kind: "shield" | "alert" | "stop"): SVGSVGElement {
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  svg.setAttribute("class", "glyph");
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("aria-hidden", "true");
  svg.setAttribute("fill", "none");
  svg.setAttribute("stroke", "currentColor");
  svg.setAttribute("stroke-width", "1.7");
  svg.setAttribute("stroke-linecap", "round");
  svg.setAttribute("stroke-linejoin", "round");

  // An outline and a mark inside it, for each of the three. The stop glyph is
  // the composer button's square inside a ring, so the card and the control
  // that produced it read as the same idea.
  const outline: Record<typeof kind, string> = {
    shield: "M12 3l7 3v5.5c0 4.2-2.9 7.9-7 9.5-4.1-1.6-7-5.3-7-9.5V6l7-3z",
    alert: "M12 4.5l8.5 15h-17l8.5-15z",
    stop: "M12 3.5a8.5 8.5 0 1 0 0 17 8.5 8.5 0 0 0 0-17z",
  };
  const inner: Record<typeof kind, string> = {
    shield: "M12 8.5v4m0 3h.01",
    alert: "M12 10v3.5m0 3h.01",
    stop: "M9.75 9.75h4.5v4.5h-4.5z",
  };

  const path = document.createElementNS("http://www.w3.org/2000/svg", "path");
  path.setAttribute("d", outline[kind]);
  svg.append(path);

  const mark = document.createElementNS("http://www.w3.org/2000/svg", "path");
  mark.setAttribute("d", inner[kind]);
  svg.append(mark);

  return svg;
}

/* ------------------------------------------------------------------ */
/* pane sizes and the collapsed sidebar                                */
/* ------------------------------------------------------------------ */

/**
 * Hand both pane edges to the reader.
 *
 * The two handles are aware of each other: how wide either pane may be
 * depends on how wide the other one is, because what they are really
 * dividing up is the room left over once the conversation has kept its
 * minimum. That is why the bounds are functions and not numbers.
 */
function wireLayout(): void {
  const saved = readLayout(layoutStorage);
  const root = dom.app;

  sidebarResizer = new PaneResizer({
    handle: dom.sidebarResizer,
    root,
    property: "--sidebar-w",
    sign: 1,
    bounds: () =>
      sidebarBounds({
        viewport: window.innerWidth,
        other: isRightPaneOpen() ? (artifactsResizer?.current ?? 0) : 0,
      }),
    measure: () => dom.sidebar.getBoundingClientRect().width,
    onCommit: (px) => {
      saveWidth(layoutStorage, "sidebar", px);
      describeHandles();
    },
  });

  const rightPaneBounds = () =>
    artifactsBounds({
      viewport: window.innerWidth,
      other: sidebarIsCollapsed(root) ? 0 : (sidebarResizer?.current ?? 0),
    });

  artifactsResizer = new PaneResizer({
    handle: dom.artifactsResizer,
    root,
    property: "--artifacts-w",
    sign: -1,
    bounds: rightPaneBounds,
    measure: () => dom.artifacts.getBoundingClientRect().width,
    onCommit: (px) => {
      saveWidth(layoutStorage, "artifacts", px);
      settingsResizer?.set(px);
      agentsResizer?.set(px);
      describeHandles();
    },
  });

  settingsResizer = new PaneResizer({
    handle: dom.settingsResizer,
    root,
    property: "--artifacts-w",
    sign: -1,
    bounds: rightPaneBounds,
    measure: () => dom.settingsPane.getBoundingClientRect().width,
    onCommit: (px) => {
      saveWidth(layoutStorage, "artifacts", px);
      artifactsResizer?.set(px);
      agentsResizer?.set(px);
      describeHandles();
    },
  });

  agentsResizer = new PaneResizer({
    handle: dom.agentsResizer,
    root,
    property: "--artifacts-w",
    sign: -1,
    bounds: rightPaneBounds,
    measure: () => dom.agentsPane.getBoundingClientRect().width,
    onCommit: (px) => {
      saveWidth(layoutStorage, "artifacts", px);
      artifactsResizer?.set(px);
      settingsResizer?.set(px);
      describeHandles();
    },
  });

  if (saved.sidebar !== null) {
    sidebarResizer.set(saved.sidebar);
  }
  if (saved.artifacts !== null) {
    artifactsResizer.set(saved.artifacts);
    settingsResizer.set(saved.artifacts);
    agentsResizer.set(saved.artifacts);
  }
  setSidebarCollapsed(root, saved.collapsed, dom.menu);
  describeHandles();

  // A window that got smaller can leave a saved pane sitting over the
  // conversation, so both widths are put back inside their limits whenever
  // the window changes size.
  window.addEventListener("resize", () => {
    sidebarResizer?.reclamp();
    artifactsResizer?.reclamp();
    settingsResizer?.reclamp();
    agentsResizer?.reclamp();
  });
}

/**
 * Both handles, told where they stand.
 *
 * Both and not just the one that moved. Moving either edge changes how far
 * the other may go, and a gesture is a run of events rather than one, so the
 * only way to be sure the pair is right when the run ends is to write both
 * every time. A stale `aria-valuemax` is a limit announced to somebody that
 * is not the limit they will hit.
 */
function describeHandles(): void {
  sidebarResizer?.describe();
  artifactsResizer?.describe();
  settingsResizer?.describe();
  agentsResizer?.describe();
}

/* ------------------------------------------------------------------ */
/* artifact pane                                                       */
/* ------------------------------------------------------------------ */

/** The file currently open, so a refresh can put it back. */
let openArtifact: string | null = null;
/**
 * The listing as it was when the turn started, and what has changed since.
 *
 * A run produces files, and until this existed the only way to find out was to
 * open the pane and press Refresh. The snapshot is what makes "produced" a
 * question with an answer: everything new or newer than this is something the
 * run did.
 */
let artifactsAtTurnStart: ArtifactStamp[] | null = null;
/** Paths this turn has produced, so the list can mark them. */
const producedThisTurn = new Set<string>();
/**
 * Every file the last listing reported.
 *
 * The one input to `linkFiles`, and deliberately the only one: a name an
 * answer wrote opens a file because the workspace says that file is there,
 * never because the model said so. See `file-links.ts`.
 */
let knownArtifacts: string[] = [];

/**
 * Remember what the workspace holds, and make the answers that name a file
 * openable.
 *
 * Called wherever a listing arrives, because an answer can name a file before
 * the listing has caught up with it. The pass runs over the whole transcript
 * each time, and a reference it already upgraded is no longer a code span for
 * it to find, so running it again costs nothing and wraps nothing twice.
 */
function noteArtifacts(files: readonly ArtifactStamp[]): void {
  knownArtifacts = files.map((file) => file.path);
  linkFiles(dom.transcript, knownArtifacts, openArtifactFromAnswer);
}

/** Open a file an answer named, the way an investigate run opens its draft. */
function openArtifactFromAnswer(path: string): void {
  showArtifactsPane();
  void showArtifact(path);
}

/** When the listing was last fetched, to keep tool activity from hammering it. */
let lastArtifactPoll = 0;
/** How often tool activity may trigger a listing refresh. */
const ARTIFACT_POLL_MS = 1500;

const pane: Pane = {
  get doc() {
    return dom.artifactDoc;
  },
  get frame() {
    return dom.artifactFrame;
  },
  get pdf() {
    return dom.artifactPdf;
  },
  get image() {
    return dom.artifactImage;
  },
  get empty() {
    return dom.artifactEmpty;
  },
};

function wireArtifacts(): void {
  // The Files button is a picker now, not a pane switch. The listing used to
  // sit on top of the pane and take a third of it, which was the third the
  // document wanted; the pane is a document reader and this is how you
  // choose the document.
  dom.artifactsBtn.addEventListener("click", () => {
    if (dom.filesPopover.hidden) {
      void openFilesMenu();
    } else {
      closeFilesMenu();
    }
  });
  dom.artifactsClose.addEventListener("click", closeArtifacts);
  dom.artifactsRefresh.addEventListener("click", () => {
    void refreshArtifacts();
  });
  document.addEventListener("click", (event) => {
    if (dom.filesPopover.hidden) {
      return;
    }
    // The button is inside the menu, so its own click is handled above and
    // this one sees it as inside and leaves it alone.
    const target = event.target;
    if (target instanceof Node && dom.filesMenu.contains(target)) {
      return;
    }
    closeFilesMenu();
  });
  document.addEventListener("keydown", (event) => {
    if (event.key === "Escape" && !dom.filesPopover.hidden) {
      closeFilesMenu();
      dom.artifactsBtn.focus();
    }
  });
}

async function openFilesMenu(): Promise<void> {
  dom.filesPopover.hidden = false;
  dom.artifactsBtn.setAttribute("aria-expanded", "true");
  await refreshArtifacts();
}

function closeFilesMenu(): void {
  dom.filesPopover.hidden = true;
  dom.artifactsBtn.setAttribute("aria-expanded", "false");
}

/** Give the preview its column. Says nothing about which file is in it. */
function showArtifactsPane(): void {
  openRightPane("artifacts");
}

function closeArtifacts(): void {
  if (dom.app.dataset.rightPane === "artifacts") {
    closeRightPane();
  }
}

/** The most recently written file this turn produced, if any. */
let newestProducedPath: string | null = null;

/** Back to knowing nothing about what any run wrote. */
function forgetProducedArtifacts(): void {
  producedThisTurn.clear();
  newestProducedPath = null;
  artifactsAtTurnStart = null;
}

/**
 * Take the "before" picture for this turn.
 *
 * Deliberately the listing and not the tool stream. How a file got written is
 * not knowable from a tool summary: a PDF that pandoc produced under
 * `run_command` names no path anywhere, and it is exactly as much a result of
 * the run as one `write_file` wrote. Asking the directory catches both.
 */
async function snapshotArtifacts(): Promise<void> {
  forgetProducedArtifacts();
  try {
    artifactsAtTurnStart = (await listArtifacts()).files;
    noteArtifacts(artifactsAtTurnStart);
  } catch {
    // No snapshot means nothing gets claimed as produced this turn. Quietly
    // doing nothing beats badging the button over a failed request.
    artifactsAtTurnStart = null;
  }
}

/**
 * Look for files the run has produced and surface them.
 *
 * The newest one is shown either way, and a closed pane opens to show it.
 *
 * It used to stay shut and put a count on the Files button instead, on the
 * reasoning that a pane appearing over a half-read answer is an interruption.
 * In use that was wrong in the ordinary case: asking for a document and
 * getting a small dot on a button reads as nothing having happened, and the
 * document sits there unread behind a click nobody knows to make. Somebody who
 * wants the pane out of the way can close it, and closing it is a smaller cost
 * than never finding the file.
 */
async function checkForProducedArtifacts(force = false): Promise<void> {
  const now = Date.now();
  if (!force && now - lastArtifactPoll < ARTIFACT_POLL_MS) {
    return;
  }
  lastArtifactPoll = now;

  let files: Artifact[];
  let truncated: boolean;
  try {
    const listing = await listArtifacts();
    files = listing.files;
    truncated = listing.truncated;
  } catch {
    return;
  }

  // Before the early return below. Nothing being fresh says nothing about
  // what the workspace holds, and the answers on the page want to know.
  noteArtifacts(files);

  const fresh = producedSince(artifactsAtTurnStart, files);
  if (!fresh.length) {
    return;
  }
  for (const file of fresh) {
    producedThisTurn.add(file.path);
  }
  newestProducedPath = fresh[0].path;

  renderArtifactList(files, truncated);
  showArtifactsPane();
  await showArtifact(newestProducedPath);
}

async function refreshArtifacts(): Promise<void> {
  try {
    const listing = await listArtifacts();
    lastArtifactPoll = Date.now();
    noteArtifacts(listing.files);
    renderArtifactList(listing.files, listing.truncated);
    // Reopening what was already open means a refresh after a run shows the
    // new contents rather than dropping the reader back to an empty pane.
    if (openArtifact && listing.files.some((f) => f.path === openArtifact)) {
      await showArtifact(openArtifact);
    }
  } catch (error) {
    dom.artifactList.replaceChildren();
    setArtifactMessage(`Could not list files: ${describeError(error)}`);
  }
}

function renderArtifactList(files: Artifact[], truncated: boolean): void {
  dom.artifactList.replaceChildren();
  if (!files.length) {
    const empty = el("li", "artifact-none");
    empty.textContent = "Nothing here yet. Files the agent writes show up in this list.";
    dom.artifactList.append(empty);
    return;
  }
  // The rows are the same as they ever were; only where they sit changed.
  // A folder holding the open file or one this turn wrote starts open, and
  // every other folder starts shut, since a run that wrote two hundred
  // images into one directory is the column this replaced.
  const reveal = new Set(producedThisTurn);
  if (openArtifact) {
    reveal.add(openArtifact);
  }
  dom.artifactList.append(
    ...artifactTree(document, files, {
      reveal,
      row: (file, label) => {
        const button = el("button", "artifact-item") as HTMLButtonElement;
        button.type = "button";
        button.dataset.path = file.path;
        // The whole path is still worth knowing, just not worth a whole row.
        button.title = file.path;
        if (file.path === openArtifact) {
          button.dataset.open = "yes";
        }
        button.append(
          textNode("span", "artifact-name", label),
          textNode("span", "artifact-size", humanBytes(file.bytes)),
        );
        if (producedThisTurn.has(file.path)) {
          // Which of these the run wrote is worth knowing after the fact, so
          // the mark outlives the badge on the button.
          button.dataset.fresh = "yes";
          button.append(textNode("span", "artifact-fresh", "new"));
        }
        button.addEventListener("click", () => {
          closeFilesMenu();
          showArtifactsPane();
          void showArtifact(file.path);
        });
        return button;
      },
    }),
  );
  if (truncated) {
    const note = el("li", "artifact-none");
    note.textContent = "That is as many as this pane lists. Narrower is better than wrong.";
    dom.artifactList.append(note);
  }
}

/**
 * Show one file.
 *
 * The decision about how is `artifact-view.ts`'s, and the part of it that
 * matters is that anything which can execute (an SVG, an HTML file) goes into
 * the sandboxed iframe by URL and is never fetched into this page. Only the
 * types this page renders itself get read as text at all.
 */
async function showArtifact(path: string): Promise<void> {
  openArtifact = path;
  setArtifactTitle(path);
  for (const node of dom.artifactList.querySelectorAll<HTMLElement>(".artifact-item")) {
    if (node.dataset.path === path) {
      node.dataset.open = "yes";
    } else {
      delete node.dataset.open;
    }
  }

  if (!needsText(path)) {
    showArtifactIn(pane, path, artifactUrl(path), null, renderMarkdown);
    return;
  }

  try {
    const text = await readArtifact(path);
    showArtifactIn(pane, path, artifactUrl(path), text, renderMarkdown);
  } catch (error) {
    // A file that vanished between listing and opening says so. An empty
    // pane and an empty file look identical, and they are not the same.
    setArtifactMessage(describeError(error));
  }
}

/**
 * Put the open file's name in the pane header.
 *
 * `textContent`, like everything else on this page that came out of the
 * workspace. A path is a name the agent chose, and a name the agent chose is
 * model output by another route.
 */
function setArtifactTitle(path: string | null): void {
  if (path === null) {
    dom.artifactTitle.dataset.empty = "yes";
    dom.artifactTitle.textContent = "Preview";
    dom.artifactTitle.removeAttribute("title");
    return;
  }
  delete dom.artifactTitle.dataset.empty;
  dom.artifactTitle.textContent = path;
  // The header ellipsises a long path, so the whole of it lives here too.
  dom.artifactTitle.title = path;
}

function setArtifactMessage(text: string): void {
  dom.artifactDoc.hidden = true;
  dom.artifactFrame.hidden = true;
  dom.artifactFrame.removeAttribute("src");
  dom.artifactPdf.hidden = true;
  dom.artifactPdf.removeAttribute("src");
  dom.artifactImage.hidden = true;
  dom.artifactImage.removeAttribute("src");
  dom.artifactEmpty.hidden = false;
  dom.artifactEmpty.textContent = text;
}

function humanBytes(bytes: number): string {
  if (bytes < 1024) {
    return `${bytes} B`;
  }
  if (bytes < 1024 * 1024) {
    return `${Math.round(bytes / 1024)} KB`;
  }
  return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
}
