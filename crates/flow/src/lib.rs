//! Flows: a run moves one subject through a graph of stations. Each station's
//! tasks are done by a session working from a skill, by the application's own
//! code, by someone outside, or by a child run; whether a station passes is
//! judged on structured signals only — outputs checked against a contract, gates,
//! confirmations. While a task works, each tool call it makes is judged against its
//! permissions; rules are read by the sessions and never enforced. A station that does not
//! pass can be reworked: it and everything downstream of it start again.
//!
//! The library links nothing of Harnix or Agix (`tests/deps.rs`): it does not know where runs
//! are stored, who the users are, who may do what, or how a gate runs — the host hands those in
//! as the traits in [`kernel::host`]. Harnix's host is the extension `harnix-ext-flow`; how
//! another one takes the library in is `docs/embed.en.md`.
//!
//! ```text
//! kernel/def.rs       the definition (YAML) and its JSON Schema
//! kernel/validate.rs  structural validation: every problem at once
//! kernel/refs.rs      ${...} references and assertions
//! kernel/output.rs    the output directory's template
//! kernel/run.rs       the run record (snapshot + history) and its JSON Schema
//! kernel/host.rs      what the host implements; events, work items, outcomes
//! kernel/layout.rs    where the host keeps what the library writes for a project
//! kernel/engine.rs    every operation: load → compute → commit against revs
//! kernel/parts.rs     rules, policies and permissions, gates, hooks; judging a call
//! kernel/protocol.rs  the protocol layer put before a session task's skill
//! kernel/schema.rs    a minimal value for a JSON Schema (dry runs)
//! store.rs            MemStore, FileStore
//! packs.rs            MemPacks, DirPacks (both can be writable; DirPacks takes plugins), ProjectPacks
//! dryrun.rs           dry runs: the kernel in a sandbox, everything outside it mocked
//! wire.rs             the library's own rows (`DefRow`)
//! runner/             the runner (feature `runner`): a run's work carried out in a host's sessions
//! author.rs           the authoring tools (feature `runner`): writing flows, working runs from a conversation
//! conformance.rs      what every runner host must do, checked against a live one
//! docs/guide.*.md     the flow guide: what a flow is and how one is written
//! ```

/// The library's Rust interface — the traits a host implements, what they hand it, the names
/// offered here, how the stores and packs are built (`tests/surface.rs`). It goes up by one with
/// a change that breaks a host; additions leave it.
pub const FLOW_API_VERSION: u32 = 1;

/// The format a flow definition and its parts are read in: their optional `format:` (1 when
/// absent). One written in a later format is refused whole.
pub const DEFINITION_FORMAT: u32 = 1;

/// The format of the run records, their histories and the run ids a store keeps: each record's
/// `format`, and the `FORMAT` file of a [`FileStore`]'s directory. A store or record of a later
/// format is refused, not read in part.
pub const RUN_FORMAT: u32 = 1;

pub mod archive;
#[cfg(feature = "runner")]
pub mod author;
pub mod bundle;
pub mod dryrun;
pub mod kernel;
pub mod packs;
#[cfg(feature = "runner")]
pub mod conformance;
#[cfg(feature = "runner")]
pub mod runner;
pub mod store;
pub mod wire;

pub use dryrun::{Mocks, Sandbox};
pub use kernel::def::{
    definition_schema, duration_ms, Assert, Binds, BindsWord, ConfirmVia, RejectRule, BINDS_DELIVERABLES, DecisionMap, Executor, ExitCond, ExitWhen, WhenAnswer, FlowResult, Foreach, ForeachScript, McpApproval, McpCall, FlowDef, Guard, InputDef, MainSession,
    OnUnmet, OrSetting, Pace, Require, RequireWord, Retry, SessionBinding, Station, TaskSpec, Work, DEFAULT_OUTPUT_DIR, DEFAULT_REWORK_LIMIT,
    EFFORTS, MAIN_SESSION_KEY, MAX_REWORK_LIMIT,
};
pub use kernel::engine::{
    view, worktree_may_end, CreateIn, Engine, Prepared, DEFAULT_LEASE_MS, DEFAULT_RETRIES, MAX_LEASE_MS, MAX_SUBFLOW_DEPTH,
};
pub use kernel::host::{
    digest, facts_problem, AllowAll, Approvals, Authorizer, Catalog, ChangeSet, Clock, Delivery, Enforcement, Event, Exec,
    ExecError, ExecOutcome, ExecProfile, ExecRequest, FixedClock, GateResult, Gates, ManualClock, NoTools, Op, Origin,
    Outcome, OutputKeep, Packs, Placement,
    Programs, RunStore, StoreError, SystemClock, Tools, Withheld, WorkItem, EVENT_KINDS,
};
pub use kernel::layout::ProjectLayout;
pub use kernel::parts::{
    glob, judge, judge_under, part_schema, permissions_of, rules_of, Call, Effect, GateDef, GateKind, Granted,
    HookDef, HookKind, PartKind, Permission, Pinned, PolicyDef, Verdict, narrow_writes, resolve_writes, WriteScope, WRITE_TOOLS,
};
pub use kernel::protocol::{agent_tag, ask_rules, skill_body, STRUCTURED_OUTPUT_TOOL};
pub use kernel::run::{
    run_schema, Actor, AgentDelivery, ApprovalRec, BoundSession, CheckRec, CheckStatus, ConfirmRec, Evidence, Finding, ForcedRec, ForkPoint, ForkRec, GateVerdict, History, Lease, ParentRef, Severity,
    ArchiveRef, AskRec, DeliveryRec, PauseRec, Phase, ReworkRec, RunQuery, RunRecord, RunStatus, RunSummary, RunView, StationRec,
    StationStatus, TaskExitRec, TaskRec, TaskStatus, Tokens, Trigger, Usage, Votes, NotRequiredRec, WhenRec, Workspace, WorktreeEnd, WorktreeOutcome,
    WorktreeRec, AGENT_KIND, DEVICE_KIND, FLOW_KIND,
};
pub use kernel::route::{Route, RouteCandidate};
pub use kernel::run::{ProposalKind, ProposalRec, ProposalStatus, RoutedBy, RoutedRec, SwitchRec};
pub use kernel::schema::minimal;
pub use kernel::validate::{part_problems, validate, validate_yaml, Problem};
pub use kernel::{FlowError, Result};
#[cfg(feature = "script")]
pub use runner::{doctor, doctor_with, DoctorExec, DoctorFinding, DoctorLevel, DoctorReport, DOCTOR_TIMEOUT};
pub use packs::{project_pack_dir, DirPacks, MemPacks, ProjectPacks, ProjectTrust, Shadowing};
pub use store::{FileStore, Hooked, MemStore};

/// The flow guide (`docs/guide.*.md`): what a flow is and how one is written, for the people who
/// write flows and for the session that helps them.
pub const GUIDE_EN: &str = include_str!("../docs/guide.en.md");
pub const GUIDE_ZH: &str = include_str!("../docs/guide.zh-CN.md");

/// The guide's chapters beyond the overview (`docs/guide/<topic>.*.md`): how to write each kind of
/// check that holds a station, read when a flow needs one rather than every time.
pub const GUIDE_TOPICS: &[&str] = &["gates", "confirm", "deliver"];

/// A chapter of the guide, by its name in [`GUIDE_TOPICS`]; `None` for another name.
pub fn guide_topic(topic: &str, zh: bool) -> Option<&'static str> {
    Some(match (topic, zh) {
        ("gates", false) => include_str!("../docs/guide/gates.en.md"),
        ("gates", true) => include_str!("../docs/guide/gates.zh-CN.md"),
        ("confirm", false) => include_str!("../docs/guide/confirm.en.md"),
        ("confirm", true) => include_str!("../docs/guide/confirm.zh-CN.md"),
        ("deliver", false) => include_str!("../docs/guide/deliver.en.md"),
        ("deliver", true) => include_str!("../docs/guide/deliver.zh-CN.md"),
        _ => return None,
    })
}
