//! The run record: a snapshot the kernel computes and the host stores, plus an
//! append-only history written in the same commit.
//!
//! The JSON shape is serde's output; [`run_schema`] is its JSON Schema.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::def::{FlowDef, Pace};
use super::parts::Pinned;

/// Whoever did something. The kernel records it and never interprets it.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Actor {
    pub kind: String,
    pub id: String,
}

impl Actor {
    pub fn new(kind: impl Into<String>, id: impl Into<String>) -> Self {
        Self {
            kind: kind.into(),
            id: id.into(),
        }
    }

    /// The kernel itself, under a role name: `dispatch` (auto-claims), `auto` (on_unmet
    /// rework), `clock` (lease expiry), `gate`, `evaluate`.
    pub fn flow(role: &str) -> Self {
        Self::new(FLOW_KIND, role)
    }

    /// A session handing in its own task, as the host's dispatcher lets it (`id`: the session).
    pub fn agent(session: impl Into<String>) -> Self {
        Self::new(AGENT_KIND, session)
    }

    /// A person, through a paired device (`id`: the device).
    pub fn device(device: impl Into<String>) -> Self {
        Self::new(DEVICE_KIND, device)
    }
}

/// The kind of [`Actor::flow`]: the kernel and the host's dispatcher acting for it.
pub const FLOW_KIND: &str = "flow";
/// The kind of [`Actor::agent`]: a session task's own session, through the host's tools.
pub const AGENT_KIND: &str = "agent";
/// The kind of [`Actor::device`]: a person, through the device that called.
pub const DEVICE_KIND: &str = "device";

impl std::fmt::Display for Actor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}", self.kind, self.id)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Active,
    Finished,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum StationStatus {
    /// Not entered yet: some of its needs have not finished.
    Pending,
    /// Entered with `hold`; waits for a release.
    Held,
    /// Tasks running, or waiting on a gate, a confirmation or children.
    Working,
    /// Judged and some exit condition failed.
    Unmet,
    Passed,
    /// `when` did not hold. Counts as finished for whoever needs it.
    Skipped,
    /// Swept by a rework; re-entered once its needs have finished again.
    Stale,
}

impl StationStatus {
    /// Finished, as far as downstream `needs` are concerned.
    pub fn is_done(self) -> bool {
        matches!(self, Self::Passed | Self::Skipped)
    }

    /// Entered in the current round and not finished.
    pub fn is_open(self) -> bool {
        matches!(self, Self::Held | Self::Working | Self::Unmet)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Ready,
    Claimed,
    Submitted,
    Failed,
    Cancelled,
}

/// A claim on a task: who, the fencing token, and until when.
///
/// The token is the claimant's alone: a [`RunView`] (what readers get) carries it empty, and
/// an empty token is left out of the JSON.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Lease {
    pub by: Actor,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub token: String,
    /// Epoch milliseconds. Subflow tasks hold a lease that never expires.
    pub until: u64,
}

/// One task of a station.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct TaskRec {
    pub id: String,
    /// The `foreach` item this task works on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(type = "unknown"))]
    pub item: Option<Value>,
    pub status: TaskStatus,
    /// Claims made in the current series (a manual retry starts a new one).
    #[serde(default)]
    pub attempt: u32,
    /// The current claim. Kept after a submit: its token allows a resubmission.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease: Option<Lease>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(type = "unknown"))]
    pub output: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The session working on it, as the module reported (`attach_session`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// The child run of a subflow task.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child: Option<String>,
    /// When the current attempt was claimed (epoch ms).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<u64>,
    /// When it was handed in or failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<u64>,
    /// The tokens of the turns that worked on it, over every attempt (xops-03 §4).
    #[serde(default, skip_serializing_if = "Usage::is_empty")]
    pub usage: Usage,
    /// Set while its session waits for a person to answer a call an `ask` permission holds
    /// (xops-04 §3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asking: Option<AskRec>,
    /// Who handed the output in, and as what (docs/design/flows.md §6.4, in Conix).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<DeliveryRec>,
    /// Its station's `task_exit` gates on its latest hand-in: waiting, taken, or sent back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_exit: Option<TaskExitRec>,
}

/// A hand-in judged by its station's `task_exit` gates. While they run the task stays claimed (its
/// lease does not run out: the wait is the flow's, not the worker's) and the output waits here;
/// taken, it becomes the task's output; sent back, it stays here with what was found.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct TaskExitRec {
    /// Which hand-in of the task's this is (from 1): a result for another one is not this one's.
    pub seq: u32,
    /// `wait` while a gate runs; `pass` taken; `fail` or `error` sent back.
    pub status: CheckStatus,
    /// One per `task_exit` condition, `cond` its index.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<CheckRec>,
    /// What was handed in, until it is taken.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    #[cfg_attr(feature = "ts", ts(type = "unknown"))]
    pub output: Value,
    pub by: Actor,
    pub at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentDelivery>,
}

impl TaskExitRec {
    /// What did not pass, in one piece, for the task sent back to fix it.
    pub fn explain(&self) -> String {
        self.checks
            .iter()
            .filter(|c| matches!(c.status, CheckStatus::Fail | CheckStatus::Error))
            .map(|c| format!("{}: {}", c.label, c.explain()))
            .collect::<Vec<_>>()
            .join("; ")
    }
}

/// How a task's output came in: who handed it in, when, as which kind of executor — and for a
/// sub-agent task, the sub-agent's own task it came from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct DeliveryRec {
    pub by: Actor,
    pub at: u64,
    /// The executor's kind (`session`, `agent`, `program`, `external`, `subflow`).
    pub executor: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentDelivery>,
}

/// The sub-agent task a sub-agent station's output came from, as the host saw it end.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct AgentDelivery {
    /// The engine's task id.
    pub task: String,
    /// Its own session (the sub-agent's side chain), when the host knows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// How it ended, as the host says (`done`…); `unknown` when the host cannot tell.
    pub status: String,
    /// Whether the host could check it: a host that cannot is taken at its word.
    pub verified: bool,
    #[serde(default, skip_serializing_if = "Usage::is_empty")]
    pub usage: Usage,
}

/// A call held for a person (xops-04 §3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct AskRec {
    pub tool: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
    pub since: u64,
}

impl TaskRec {
    pub fn new(id: impl Into<String>, item: Option<Value>) -> Self {
        Self {
            id: id.into(),
            item,
            status: TaskStatus::Ready,
            attempt: 0,
            lease: None,
            output: None,
            error: None,
            session: None,
            child: None,
            started_at: None,
            ended_at: None,
            usage: Usage::default(),
            asking: None,
            delivery: None,
            task_exit: None,
        }
    }

    /// A hand-in of it is still being judged by its station's `task_exit`.
    pub fn checking(&self) -> bool {
        self.status == TaskStatus::Claimed && self.task_exit.as_ref().is_some_and(|x| x.status == CheckStatus::Wait)
    }

    /// Ready or claimed: still to be done.
    pub fn in_flight(&self) -> bool {
        matches!(self.status, TaskStatus::Ready | TaskStatus::Claimed)
    }
}

/// Tokens a model spent, summed over turns (`turn_complete.usage`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(default)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub cache_read_input_tokens: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub cache_creation_input_tokens: u64,
    /// How many turns were counted.
    pub turns: u64,
    /// Of these, what each model the calls actually went to spent (the engine's `served`, after
    /// routing): a session's turn is the session's own calls and its sub-agents', often on other
    /// models, and a provider out of quota hands the call to the next. What no call names — side
    /// calls (compaction, memory), a sub-agent still running when the turn ended — is the rest:
    /// the sum here can be less than the whole, never more.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub by_model: BTreeMap<String, Tokens>,
}

/// One model's tokens.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(default)]
pub struct Tokens {
    pub input_tokens: u64,
    pub output_tokens: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub cache_read_input_tokens: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub cache_creation_input_tokens: u64,
}

impl Tokens {
    /// One call's usage, from the engine's `usage` object; missing fields count 0.
    pub fn of(v: &Value) -> Self {
        let n = |k: &str| v.get(k).and_then(Value::as_u64).unwrap_or(0);
        Self {
            input_tokens: n("input_tokens"),
            output_tokens: n("output_tokens"),
            cache_read_input_tokens: n("cache_read_input_tokens"),
            cache_creation_input_tokens: n("cache_creation_input_tokens"),
        }
    }

    pub fn add(&mut self, o: &Tokens) {
        self.input_tokens += o.input_tokens;
        self.output_tokens += o.output_tokens;
        self.cache_read_input_tokens += o.cache_read_input_tokens;
        self.cache_creation_input_tokens += o.cache_creation_input_tokens;
    }
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

impl Usage {
    /// One turn's usage, from the engine's `usage` object; missing fields count 0.
    pub fn of_turn(v: &Value) -> Self {
        let n = |k: &str| v.get(k).and_then(Value::as_u64).unwrap_or(0);
        Self {
            input_tokens: n("input_tokens"),
            output_tokens: n("output_tokens"),
            cache_read_input_tokens: n("cache_read_input_tokens"),
            cache_creation_input_tokens: n("cache_creation_input_tokens"),
            turns: 1,
            by_model: BTreeMap::new(),
        }
    }

    pub fn add(&mut self, o: &Usage) {
        self.input_tokens += o.input_tokens;
        self.output_tokens += o.output_tokens;
        self.cache_read_input_tokens += o.cache_read_input_tokens;
        self.cache_creation_input_tokens += o.cache_creation_input_tokens;
        self.turns += o.turns;
        for (m, t) in &o.by_model {
            self.by_model.entry(m.clone()).or_default().add(t);
        }
    }

    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Input (cache included) and output.
    pub fn total(&self) -> u64 {
        self.input_tokens
            + self.output_tokens
            + self.cache_read_input_tokens
            + self.cache_creation_input_tokens
    }
}

/// A pause: who asked and when (xops-03 §3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PauseRec {
    pub by: Actor,
    pub at: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus {
    Pass,
    Fail,
    /// Not decided yet: a gate running, a confirmation or children outstanding.
    #[default]
    Wait,
    /// A gate that did not get to a conclusion (a timeout, a script that threw, a path out of
    /// bounds): the station is unmet, but it is not reworked automatically — no session can fix
    /// a gate. Running the gates again is a person's (`Engine::rerun_gates`).
    Error,
}

/// A gate's conclusion (docs/design/flows.md §3, in Conix).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum GateVerdict {
    Pass,
    Fail,
    Error,
}

impl GateVerdict {
    pub fn status(self) -> CheckStatus {
        match self {
            Self::Pass => CheckStatus::Pass,
            Self::Fail => CheckStatus::Fail,
            Self::Error => CheckStatus::Error,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    #[default]
    Error,
    Warn,
}

/// One thing a gate found wrong.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Finding {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub rule: String,
    #[serde(default)]
    pub severity: Severity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u64>,
    pub message: String,
}

impl Finding {
    pub fn new(rule: impl Into<String>, message: impl Into<String>) -> Self {
        Self { rule: rule.into(), severity: Severity::Error, path: None, line: None, message: message.into() }
    }

    pub fn at(mut self, path: impl Into<String>) -> Self {
        self.path = Some(path.into());
        self
    }

    pub fn line(mut self, line: u64) -> Self {
        self.line = Some(line);
        self
    }

    /// One line for people and for the session sent back to fix it.
    pub fn line_text(&self) -> String {
        let at = match (&self.path, self.line) {
            (Some(p), Some(l)) => format!("{p}:{l}: "),
            (Some(p), None) => format!("{p}: "),
            _ => String::new(),
        };
        let warn = if self.severity == Severity::Warn { "warning: " } else { "" };
        format!("{at}{warn}{}", self.message)
    }
}

/// A file a gate's conclusion rests on, as it was when the gate read it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Evidence {
    /// Relative to the run's workspace.
    pub path: String,
    pub sha256: String,
    pub size: u64,
}

/// The latest result of one exit condition (or of the tasks, `cond: None`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct CheckRec {
    /// Index into the station's `exit`; `None` for the station's tasks themselves.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cond: Option<usize>,
    pub kind: String,
    pub label: String,
    pub round: u32,
    pub status: CheckStatus,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
    pub at: u64,
    /// A gate's findings, evidence and metrics (`GateResult`), kept with its conclusion.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub findings: Vec<Finding>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<Evidence>,
    #[serde(default, skip_serializing_if = "serde_json::Map::is_empty")]
    #[cfg_attr(feature = "ts", ts(type = "Record<string, unknown>"))]
    pub metrics: serde_json::Map<String, Value>,
    /// A gate's facts (`GateResult::facts`), what a later `when` reads.
    #[serde(default, skip_serializing_if = "serde_json::Map::is_empty")]
    #[cfg_attr(feature = "ts", ts(type = "Record<string, unknown>"))]
    pub facts: serde_json::Map<String, Value>,
    /// An exit with a `when`: whether it was required in this judgement, and why.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<WhenRec>,
}

/// How an exit's `when` came out (in Conix: docs/design/flows.md §4.2).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct WhenRec {
    /// `true`: required — the value said so, or gave no definite answer (`why` says which);
    /// `false`: not required, the value said so; absent: not known yet — the gate of this station it
    /// reads is still running, so the exit waits with it and asks for nothing meanwhile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required: Option<bool>,
    pub why: String,
    /// The value read, when there was one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(type = "unknown"))]
    pub value: Option<Value>,
}

/// An exit its `when` made not required this round: kept on the station, so that an exit left out
/// shows as left out, with what said so.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct NotRequiredRec {
    /// Index into the station's `exit`.
    pub cond: usize,
    pub label: String,
    pub round: u32,
    pub when: super::def::ExitWhen,
    #[cfg_attr(feature = "ts", ts(type = "unknown"))]
    pub value: Value,
}

impl CheckRec {
    /// An exit whose `when` has not made it required (not known yet, or not required): a check
    /// that stands for no judgement of the exit itself — nothing asked for, no result to wait for.
    pub fn held_by_when(&self) -> bool {
        self.when.as_ref().is_some_and(|w| w.required != Some(true))
    }
}

/// How many findings an explanation spells out; the rest are counted.
const FINDINGS_SHOWN: usize = 10;

impl CheckRec {
    /// What is wrong, in one piece: the detail, then the findings (a few, the rest counted).
    /// What a person reads in the station, and what a session sent back to fix it is told.
    pub fn explain(&self) -> String {
        let mut parts = vec![];
        if !self.detail.is_empty() {
            parts.push(self.detail.clone());
        }
        parts.extend(self.findings.iter().take(FINDINGS_SHOWN).map(Finding::line_text));
        if self.findings.len() > FINDINGS_SHOWN {
            parts.push(format!("{} more", self.findings.len() - FINDINGS_SHOWN));
        }
        // A conditional exit says why it is there: most of all when no definite answer made it so.
        if let Some(w) = self.when.as_ref().filter(|w| w.required == Some(true)) {
            parts.push(format!("required: {}", w.why));
        }
        if parts.is_empty() {
            self.label.clone()
        } else {
            parts.join("; ")
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ConfirmRec {
    pub by: Actor,
    pub at: u64,
    pub round: u32,
    pub pass: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// How it was decided: `person` (absent) or `mcp`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<super::def::ConfirmVia>,
    /// The outside request it was decided in: its link, else its id.
    #[serde(default, rename = "ref", skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    /// The `confirm` exit it is a vote for, when it is one exit's alone (an outside approval's);
    /// `None` counts for every `confirm` exit of the station.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cond: Option<usize>,
    /// On the vote that passed the exit: what was approved, path (relative to the workspace) →
    /// sha256, as it was then. `None` until recorded; empty when the exit binds no file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binds: Option<BTreeMap<String, String>>,
}

/// A confirmation asked of an outside approval system (`via: mcp`): what the request gave back,
/// so that a restart polls the same request and does not open another.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ApprovalRec {
    /// Index into the station's `exit`.
    pub cond: usize,
    pub round: u32,
    pub requested_at: u64,
    /// The request tool's result.
    #[cfg_attr(feature = "ts", ts(type = "unknown"))]
    pub request: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub polled_at: Option<u64>,
}

/// A station passed by force: who, why, and what was not met at the time.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ForcedRec {
    pub by: Actor,
    pub at: u64,
    pub reason: String,
    pub unmet: Vec<CheckRec>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct StationRec {
    pub status: StationStatus,
    /// The current round: bumped on every entry (a skip included). 0 = never entered.
    #[serde(default)]
    pub round: u32,
    /// Rounds that ran (skips excluded); the rework limit is checked against it.
    #[serde(default)]
    pub rounds_total: u32,
    /// Automatic reworks `on_unmet` has done from this station, over all rounds.
    #[serde(default)]
    pub auto_reworks: u32,
    /// Skill name → content digest, pinned on entry.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub skill_digest: BTreeMap<String, String>,
    /// Rule name → content digest, pinned on entry (xops-04 §2).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub rule_digest: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tasks: Vec<TaskRec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<CheckRec>,
    /// The exits its latest judgement found not required (`when`), with what said so.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub not_required: Vec<NotRequiredRec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub confirms: Vec<ConfirmRec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forced: Option<ForcedRec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entered_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left_at: Option<u64>,
    /// Tokens of tasks a later round no longer has (a skip, other items), still spent.
    #[serde(default, skip_serializing_if = "Usage::is_empty")]
    pub spent: Usage,
    /// Why this round started over, when a rework started it: what the session doing it again is
    /// told first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reworked: Option<ReworkRec>,
    /// The outside approvals asked for (`via: mcp` confirmations).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub approvals: Vec<ApprovalRec>,
    /// Where its subflow tasks in worktrees of their own branched from (`runner/fork.rs`): the
    /// fork commit of the round, made once for every child of that round.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fork: Option<ForkPoint>,
}

/// The commit a station's children in worktrees of their own branch from: everything the
/// parent's worktree held when the first of them was dispatched in `round`, committed on the
/// parent's branch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ForkPoint {
    pub round: u32,
    pub commit: String,
    pub at: u64,
    /// The id taken for the child of each task that forks this round, task by task, when the
    /// commit was made: its worktree is `<worktrees_root>/<id>`, known before it is made, so the
    /// children forked first are kept from reading the ones forked after (`ForkRec::siblings`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub children: BTreeMap<String, String>,
}

/// A round started by a rework: by whom, why, and — sent back by a station left unmet — what
/// was not met there.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ReworkRec {
    pub by: Actor,
    pub at: u64,
    pub reason: String,
    /// The station whose unmet checks sent it back (`on_unmet`); `None` for a rework asked for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unmet: Vec<CheckRec>,
}

impl StationRec {
    pub fn new() -> Self {
        Self {
            status: StationStatus::Pending,
            round: 0,
            rounds_total: 0,
            auto_reworks: 0,
            skill_digest: BTreeMap::new(),
            rule_digest: BTreeMap::new(),
            tasks: vec![],
            checks: vec![],
            not_required: vec![],
            confirms: vec![],
            forced: None,
            entered_at: None,
            left_at: None,
            spent: Usage::default(),
            reworked: None,
            approvals: vec![],
            fork: None,
        }
    }

    pub fn task(&self, id: &str) -> Option<&TaskRec> {
        self.tasks.iter().find(|t| t.id == id)
    }

    pub fn task_mut(&mut self, id: &str) -> Option<&mut TaskRec> {
        self.tasks.iter_mut().find(|t| t.id == id)
    }

    /// Clear the tasks, keeping what they spent.
    pub fn clear_tasks(&mut self) {
        for t in std::mem::take(&mut self.tasks) {
            self.spent.add(&t.usage);
        }
    }

    /// No task is ready or claimed.
    pub fn tasks_settled(&self) -> bool {
        !self.tasks.iter().any(TaskRec::in_flight)
    }

    /// Its tasks' usage, and what tasks gone from it spent.
    pub fn usage(&self) -> Usage {
        let mut u = self.spent.clone();
        for t in &self.tasks {
            u.add(&t.usage);
        }
        u
    }
}

impl Default for StationRec {
    fn default() -> Self {
        Self::new()
    }
}

/// The task of a parent run a child run serves.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ParentRef {
    pub run: String,
    pub station: String,
    pub task: String,
}

/// A session bound to a run's session key: the tasks of that key take their turns in it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct BoundSession {
    /// The session, as the host names it (Harnix: `<instance>/<session id>`).
    pub id: String,
    /// What the host opened it with — its scene, model, delivery…, as the host writes them: a
    /// later task of the key is not put in a session opened otherwise than it would open one.
    /// `null` when the host said nothing.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    #[cfg_attr(feature = "ts", ts(type = "Record<string, unknown> | null"))]
    pub opened_with: Value,
}

/// One execution of a flow on one subject.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RunRecord {
    /// The state format it is written in (`RUN_FORMAT`): a library that reads an older one
    /// refuses it.
    #[serde(default = "super::def::first_format")]
    pub format: u32,
    pub id: String,
    pub flow: String,
    /// Digest of the definition text the run was started from.
    pub def_digest: String,
    /// The definition, pinned at creation: a changed pack does not affect a running run.
    pub def: FlowDef,
    /// The policies and gates the definition refers to, pinned with it (xops-04).
    #[serde(default, skip_serializing_if = "Pinned::is_empty")]
    pub parts: Pinned,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    pub subject: String,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(type = "Record<string, unknown>"))]
    pub inputs: Value,
    pub status: RunStatus,
    /// Bumped by every commit; the store compares it.
    pub rev: u64,
    /// The last history entry's `seq`.
    #[serde(default)]
    pub seq: u64,
    pub created_at: u64,
    pub created_by: Actor,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<ParentRef>,
    pub stations: BTreeMap<String, StationRec>,
    /// Session key (`run` for `per_run`, the resolved key otherwise, `@main` for the main
    /// session) → the session bound to it, and what it was opened with.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub session_keys: BTreeMap<String, BoundSession>,
    /// Set while the run is paused (xops-03 §3): nothing new is entered or dispatched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused: Option<PauseRec>,
    /// Turns of the main session that worked on no task (a person talking to it).
    #[serde(default, skip_serializing_if = "Usage::is_empty")]
    pub usage_other: Usage,
    /// The project the run works in — a task (`docs/glossary.md`, 项目任务): an absolute directory,
    /// as it was given. Absent: a run of no project, working in its own scratch directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_root: Option<String>,
    /// Where it works: the project itself, a worktree of it, or its own scratch directory.
    #[serde(default)]
    pub workspace: Workspace,
    /// Where its deliverables go: a directory in the project (a run of no project: in its own
    /// directory), resolved from its template when the run was started; `${output_dir}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_dir: Option<String>,
    /// Its bundle's data directory (in Conix: docs/design/layout.md §3), absolute: where the
    /// bundle's commands keep what lasts beyond a run, and its archive; `${data_dir}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_dir: Option<String>,
    /// How it came to be started.
    #[serde(default)]
    pub trigger: Trigger,
    /// Where else the main session is shown, as the host names the place (the start's
    /// `shown_in`; Harnix: a space besides the flow's own): where the interface opens the task.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shown_in: Option<String>,
    /// Its worktree of the project, for a run that works in one (`workspace: worktree`): made at
    /// start, and what became of it once the run was over. A child run holds its parent's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<WorktreeRec>,
    /// The commit the run's workspace stood at when it started (its worktree's `HEAD`, else the
    /// project's): what `${base_commit}` and `flow.git` measure changes against. A record, not a
    /// lookup, because the branch moves on while the run goes. Absent: the project is no git
    /// repository (or the run has no project). A child run holds its parent's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_commit: Option<String>,
    /// Started from a governed flow (`Packs::governed`): it cannot be forced past a station.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub governed: bool,
    /// Where the run was archived and the digest of the archive's `record.json` then. Written by
    /// the library, so a `record.json` edited afterwards no longer matches (`archive::verify`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive: Option<ArchiveRef>,
    /// How it goes from station to station: `step` holds every station on entry.
    #[serde(default, skip_serializing_if = "Pace::is_auto")]
    pub pace: Pace,
    /// How its flow was chosen, when it was started by name (a child run's is its parent's word).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routed: Option<RoutedRec>,
    /// Each switch to another flow of its bundle, oldest first (`Engine::switch`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub switched: Vec<SwitchRec>,
    /// What its stations' sessions proposed (a rework, a cancel) for a person to decide, oldest
    /// first (`Engine::propose`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub proposals: Vec<ProposalRec>,
}

/// How a run's flow was chosen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum RoutedBy {
    /// The start named the flow.
    Named,
    /// The start named its bundle, and the bundle's `start.route` took the first flow that
    /// accepts the inputs.
    Route,
    /// As `route`, with inputs a model judged by the bundle's `start.triage` skill.
    Triage,
}

/// How a run's flow was chosen, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RoutedRec {
    pub by: RoutedBy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// A run switched to another flow of its bundle before its first station passed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SwitchRec {
    pub from: String,
    pub to: String,
    pub by: Actor,
    pub at: u64,
    pub reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum ProposalKind {
    Rework,
    Cancel,
}

impl ProposalKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rework => "rework",
            Self::Cancel => "cancel",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum ProposalStatus {
    /// Waiting for a person.
    Open,
    /// Done as proposed: the rework went to `to` (or the run was cancelled).
    Accepted,
    /// Not taken: a person said no, or the station moved on without it.
    Dismissed,
}

/// What a station's session proposed for a person to decide.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ProposalRec {
    /// `p1`, `p2`, … within the run.
    pub id: String,
    pub station: String,
    pub round: u32,
    pub task: String,
    pub kind: ProposalKind,
    /// With `rework`: the station to go back to, one of the proposing station's rework points.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    pub reason: String,
    pub by: Actor,
    pub at: u64,
    pub status: ProposalStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_by: Option<Actor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_at: Option<u64>,
}

impl ProposalRec {
    pub fn is_open(&self) -> bool {
        self.status == ProposalStatus::Open
    }
}

/// An archive as the ledger records it (in Conix: docs/design/layout.md §3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ArchiveRef {
    /// The archive directory, relative to the project (the worktree's place in it, for a run that
    /// worked in a worktree); absolute when it is under neither.
    pub dir: String,
    /// sha256 of its `record.json` as written.
    pub record_sha256: String,
}

/// A run's worktree of its project (`docs/glossary.md`, 项目任务): outside the project, in the
/// application's state (`<worktrees>/<run>`), on the branch `harnix/flow/<run>`, made from the
/// project's `HEAD` when the run started.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct WorktreeRec {
    /// The worktree's directory, absolute.
    pub path: String,
    /// The project's place in its repository (`sub/dir`; empty at the top): the run works in
    /// `<path>/<prefix>`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub prefix: String,
    /// Its branch: `harnix/flow/<run>`.
    pub branch: String,
    /// The commit it was made from.
    pub base: String,
    /// What became of it, once someone decided; absent while nobody has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<WorktreeOutcome>,
    /// A child run's worktree of its own: what it forked from and merges back into. Absent for a
    /// run's own worktree, and for a child holding its parent's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fork: Option<ForkRec>,
}

/// Where a child run's worktree came from (`executor: {kind: subflow, workspace: worktree}`):
/// made from its parent's fork commit (its `base`), merged back into its parent's branch in its
/// parent's worktree when it delivers — by the runner, with no person to decide.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ForkRec {
    /// The parent's worktree, absolute: what the child's sessions are kept from reading.
    pub parent_path: String,
    /// The parent's branch: what the child merges into.
    pub parent_branch: String,
    /// The parent's output directory as this worktree holds it, as of the fork:
    /// `${parent.output_dir}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_output_dir: Option<String>,
    /// The worktrees of its siblings, absolute, fixed when it forked: those its station's round
    /// took ids for (`ForkPoint::children`, made yet or not) and those of its siblings still going
    /// then. Kept from reading with its parent's. `None` in a record from before it was kept: the
    /// siblings are then looked up as the session opens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub siblings: Option<Vec<String>>,
}

impl WorktreeRec {
    /// Where the run works: the project's place in the worktree.
    pub fn dir(&self) -> std::path::PathBuf {
        let path = std::path::Path::new(&self.path);
        if self.prefix.is_empty() {
            path.to_path_buf()
        } else {
            path.join(&self.prefix)
        }
    }

    /// Whether nothing more is to be done with it: merged, or discarded. A kept branch may still
    /// be merged or discarded.
    pub fn settled(&self) -> bool {
        self.outcome.as_ref().is_some_and(|o| o.kind != WorktreeEnd::Kept)
    }
}

/// What became of a run's worktree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct WorktreeOutcome {
    pub kind: WorktreeEnd,
    pub at: u64,
    pub by: Actor,
    /// `merged`: the project's branch it went into.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub into: Option<String>,
    /// `merged`: the commit that branch is at after; `kept`: the run's branch's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// `merged`: how — `fast_forward`, `merge` (a merge commit), `up_to_date` (nothing to bring).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(type = "\"fast_forward\" | \"merge\" | \"up_to_date\" | null"))]
    pub how: Option<String>,
}

/// The three ends of a run's worktree: its branch merged into the project's current branch (the
/// worktree removed); kept (the worktree removed, the branch left); discarded (both removed).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum WorktreeEnd {
    Merged,
    Kept,
    Discarded,
}

impl WorktreeEnd {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Merged => "merged",
            Self::Kept => "kept",
            Self::Discarded => "discarded",
        }
    }
}

/// Where a run works.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum Workspace {
    /// The project's own tree.
    Project,
    /// A worktree of the project, on a branch of the run's.
    Worktree,
    /// A directory of the run's own under the application's data: a run of no project.
    #[default]
    Scratch,
}

impl Workspace {
    /// What a run works in when its start does not say: the project when it has one.
    pub fn default_for(project_root: Option<&str>) -> Self {
        if project_root.is_some() {
            Self::Project
        } else {
            Self::Scratch
        }
    }

    /// What a run works in: what its start says, else — with a project — what its flow says, else
    /// [`Self::default_for`]. A flow's word means nothing to a run of no project.
    pub fn chosen(given: Option<Self>, defined: Option<Self>, project_root: Option<&str>) -> Self {
        given
            .or_else(|| defined.filter(|_| project_root.is_some()))
            .unwrap_or_else(|| Self::default_for(project_root))
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::Worktree => "worktree",
            Self::Scratch => "scratch",
        }
    }

    /// Whether it needs a project to be in.
    pub fn in_project(self) -> bool {
        matches!(self, Self::Project | Self::Worktree)
    }
}

/// How a run came to be started.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Trigger {
    /// Someone started it: a person through a device, an extension, the kernel for a child run.
    Manual { by: Actor },
    /// A schedule fired: which, and the time it was due (epoch ms).
    Schedule { schedule: String, fire_at: u64 },
}

impl Trigger {
    pub fn manual(by: Actor) -> Self {
        Self::Manual { by }
    }

    pub fn is_manual(&self) -> bool {
        matches!(self, Self::Manual { .. })
    }
}

/// What a run record kept from before the field was there reads as: started by hand, by no one
/// known.
impl Default for Trigger {
    fn default() -> Self {
        Self::manual(Actor::new("unknown", ""))
    }
}

impl RunRecord {
    pub fn station(&self, id: &str) -> Option<&StationRec> {
        self.stations.get(id)
    }

    /// Not over: a paused run is active too.
    pub fn is_active(&self) -> bool {
        self.status == RunStatus::Active
    }

    pub fn is_paused(&self) -> bool {
        self.is_active() && self.paused.is_some()
    }

    /// The run's main session (xops-03 §1), once opened.
    pub fn main_session(&self) -> Option<&str> {
        self.session_keys
            .get(super::def::MAIN_SESSION_KEY)
            .map(|b| b.id.as_str())
    }

    /// Every task's usage and the main session's other turns.
    pub fn usage(&self) -> Usage {
        let mut u = self.usage_other.clone();
        for s in self.stations.values() {
            u.add(&s.usage());
        }
        u
    }

    /// What it is doing now (xops-03 §3).
    pub fn phase(&self) -> Phase {
        let state = |s: &str| s.to_string();
        match self.status {
            RunStatus::Finished => return Phase::new("finished"),
            RunStatus::Cancelled => return Phase::new("cancelled"),
            RunStatus::Active => {}
        }
        let mut busy: Vec<String> = vec![];
        // Held for a person's answer: in hand, but waiting (xops-04 §3).
        let mut asking: Vec<String> = vec![];
        for s in &self.def.stations {
            let Some(r) = self.stations.get(&s.id) else {
                continue;
            };
            let claimed = r.tasks.iter().any(|t| {
                t.status == TaskStatus::Claimed
                    && t.asking.is_none()
                    && s.task_spec(&t.id).is_some_and(|spec| {
                        // A subflow's claim is the child's, an external one someone's outside:
                        // the run waits on them.
                        !matches!(
                            spec.executor,
                            super::def::Executor::Subflow { .. } | super::def::Executor::External { .. }
                        )
                    })
            });
            let gate = r.status == StationStatus::Working
                && r.tasks_settled()
                && r.checks.iter().any(|c| {
                    c.status == CheckStatus::Wait
                        && c.round == r.round
                        && c.kind == "gate"
                });
            if claimed || gate {
                busy.push(s.id.clone());
            } else if r.tasks.iter().any(|t| t.status == TaskStatus::Claimed && t.asking.is_some()) {
                asking.push(s.id.clone());
            }
        }
        if self.paused.is_some() {
            busy.extend(asking);
            let mut p = Phase::new(if busy.is_empty() { "paused" } else { "pausing" });
            p.stations = busy;
            return p;
        }
        if !busy.is_empty() {
            let mut p = Phase::new("running");
            p.stations = busy;
            return p;
        }
        // Waiting: on whom, station by station.
        let mut p = Phase::new("waiting");
        for s in &self.def.stations {
            let Some(r) = self.stations.get(&s.id) else {
                continue;
            };
            let why = match r.status {
                StationStatus::Held => Some("held"),
                StationStatus::Unmet => Some(
                    if r.tasks.iter().any(|t| t.status == TaskStatus::Failed) {
                        "failed"
                    } else {
                        "unmet"
                    },
                ),
                StationStatus::Working => Some(
                    if r.tasks.iter().any(|t| t.asking.is_some() && t.status == TaskStatus::Claimed) {
                        "approval"
                    } else if r.tasks.iter().any(|t| {
                        t.status == TaskStatus::Claimed
                            || (t.status == TaskStatus::Ready
                                && s.task_spec(&t.id).is_some_and(|spec| {
                                    matches!(spec.executor, super::def::Executor::External { .. })
                                }))
                    }) {
                        if r.tasks.iter().any(|t| t.child.is_some() && t.in_flight()) {
                            "children"
                        } else {
                            "external"
                        }
                    } else if r
                        .checks
                        .iter()
                        .any(|c| c.status == CheckStatus::Wait && c.kind == "confirm")
                    {
                        "confirm"
                    } else if r
                        .checks
                        .iter()
                        .any(|c| c.status == CheckStatus::Wait && c.kind == "children")
                    {
                        "children"
                    } else {
                        "work"
                    },
                ),
                _ => None,
            };
            if let Some(w) = why {
                if p.reason.is_none() {
                    p.reason = Some(state(w));
                }
                p.stations.push(s.id.clone());
            }
        }
        p
    }

    /// Stations entered and not finished, in definition order.
    pub fn open_stations(&self) -> Vec<String> {
        self.def
            .stations
            .iter()
            .filter(|s| self.stations.get(&s.id).is_some_and(|r| r.status.is_open()))
            .map(|s| s.id.clone())
            .collect()
    }

    /// The earliest expiry among claimed tasks' leases and confirmations' timeouts.
    pub fn next_expiry(&self) -> Option<u64> {
        let leases = self
            .stations
            .values()
            .flat_map(|s| &s.tasks)
            .filter(|t| t.status == TaskStatus::Claimed && !t.checking())
            .filter_map(|t| t.lease.as_ref().map(|l| l.until));
        let confirms = self
            .stations
            .iter()
            .filter(|(_, s)| s.status == StationStatus::Working)
            .filter_map(|(id, _)| super::txn::confirm_due(self, id));
        leases.chain(confirms).min()
    }

    pub fn summary(&self) -> RunSummary {
        RunSummary {
            id: self.id.clone(),
            flow: self.flow.clone(),
            title: self.title.clone(),
            subject: self.subject.clone(),
            status: self.status,
            rev: self.rev,
            created_at: self.created_at,
            finished_at: self.finished_at,
            parent: self.parent.as_ref().map(|p| p.run.clone()),
            open: self.open_stations(),
            next_expiry: self.next_expiry(),
            phase: Some(self.phase()),
            usage: self.usage(),
            dry: false,
            project_root: self.project_root.clone(),
            workspace: self.workspace,
            output_dir: self.output_dir.clone(),
            trigger: self.trigger.clone(),
            shown_in: self.shown_in.clone(),
            worktree: self.worktree.clone(),
        }
    }
}

/// What a run is doing now, for people (xops-03 §3): `running` (work in hand), `waiting` (on a
/// person or the outside: `reason` says on what — `approval` (a call held for a person, xops-04),
/// `confirm`, `held`, `unmet`, `failed`, `external`, `children`, `work`), `pausing` (paused, work still in hand), `paused`,
/// `finished`, `cancelled`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Phase {
    #[cfg_attr(
        feature = "ts",
        ts(type = "\"running\" | \"waiting\" | \"pausing\" | \"paused\" | \"finished\" | \"cancelled\"")
    )]
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The stations it is about: those working, or those waiting.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stations: Vec<String>,
}

impl Phase {
    pub fn new(state: &str) -> Self {
        Self {
            state: state.to_string(),
            reason: None,
            stations: vec![],
        }
    }
}

/// One line of a run's history. Appended, never changed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct History {
    pub run: String,
    /// 1, 2, … within the run.
    pub seq: u64,
    pub at: u64,
    pub by: Actor,
    pub op: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub station: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    #[cfg_attr(feature = "ts", ts(type = "unknown"))]
    pub detail: Value,
}

/// A run for a list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RunSummary {
    pub id: String,
    pub flow: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    pub subject: String,
    pub status: RunStatus,
    pub rev: u64,
    pub created_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// Stations entered and not finished.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open: Vec<String>,
    /// The earliest lease expiry; `tick` only loads runs where it has passed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_expiry: Option<u64>,
    /// What it is doing (`RunRecord::phase`); absent in a summary a store kept from before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<Phase>,
    #[serde(default, skip_serializing_if = "Usage::is_empty")]
    pub usage: Usage,
    /// A dry run (xops-02 §5), when a list mixes them in.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dry: bool,
    /// The project it works in (`RunRecord::project_root`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_root: Option<String>,
    #[serde(default)]
    pub workspace: Workspace,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_dir: Option<String>,
    #[serde(default)]
    pub trigger: Trigger,
    /// Where else its main session is shown (`RunRecord::shown_in`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shown_in: Option<String>,
    /// Its worktree, branch and what became of them (`RunRecord::worktree`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<WorktreeRec>,
}

/// Which runs to list. Every field set must match.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
#[serde(default)]
pub struct RunQuery {
    pub flow: Option<String>,
    pub status: Option<RunStatus>,
    pub subject: Option<String>,
    pub parent: Option<String>,
    /// Runs of this project (`project_root`, as the run was given it; a trailing `/` aside).
    pub project: Option<String>,
    /// The newest `limit` runs.
    pub limit: Option<usize>,
}

impl RunQuery {
    pub fn matches(&self, s: &RunSummary) -> bool {
        self.flow.as_ref().is_none_or(|f| *f == s.flow)
            && self.status.is_none_or(|st| st == s.status)
            && self.subject.as_ref().is_none_or(|x| *x == s.subject)
            && self
                .parent
                .as_ref()
                .is_none_or(|p| s.parent.as_ref() == Some(p))
            && self.project.as_ref().is_none_or(|p| {
                s.project_root
                    .as_deref()
                    .is_some_and(|r| same_root(r, p))
            })
    }

    /// Filter, order newest first, and cut to `limit` — what a store returns.
    pub fn apply(&self, mut all: Vec<RunSummary>) -> Vec<RunSummary> {
        all.retain(|s| self.matches(s));
        all.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(b.id.cmp(&a.id)));
        if let Some(n) = self.limit {
            all.truncate(n);
        }
        all
    }
}

/// Two project roots as written, the same directory: equal but for trailing `/`s.
pub fn same_root(a: &str, b: &str) -> bool {
    trim_root(a) == trim_root(b)
}

/// A root without its trailing `/`s (`/` stays `/`).
pub fn trim_root(root: &str) -> &str {
    let t = root.trim_end_matches('/');
    if t.is_empty() && root.starts_with('/') {
        "/"
    } else {
        t
    }
}

/// A run as a reader sees it: the record (with its pinned definition, every lease token
/// removed) and, per open station, what is not met yet.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RunView {
    pub record: RunRecord,
    /// Station id → its exit conditions not passed (failed or waiting).
    pub unmet: BTreeMap<String, Vec<CheckRec>>,
    /// What the run is doing (`RunRecord::phase`, xops-03 §3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<Phase>,
    /// Station id → how each of its `confirm` exits stands this round ("1 of 2 approvals").
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub votes: BTreeMap<String, Vec<Votes>>,
    /// The proposals still waiting for a person (every one, decided or not, is in the record).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub proposals: Vec<ProposalRec>,
}

/// How one `confirm` exit's votes stand in the station's current round.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Votes {
    /// Index into the station's `exit`.
    pub cond: usize,
    pub approvals: u32,
    pub rejections: u32,
    /// Approvals needed.
    pub min: u32,
}

impl RunView {
    pub fn def(&self) -> &FlowDef {
        &self.record.def
    }
}

/// The JSON Schema of a run record.
pub fn run_schema() -> Value {
    serde_json::to_value(schemars::schema_for!(RunRecord)).unwrap_or(Value::Null)
}
