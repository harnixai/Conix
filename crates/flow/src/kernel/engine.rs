//! The engine: every operation on runs.
//!
//! One operation = load → compute → [`RunStore::commit`] against the revs it
//! loaded → events and work. On a conflict the whole computation is thrown
//! away and done again from a fresh load (a few times, then
//! [`FlowError::Conflict`]); nothing is returned before a commit succeeds.
//! Every change made on someone's behalf asks the [`Authorizer`] first.

use std::sync::Arc;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::def::{ExitCond, FlowDef};
use super::layout::ProjectLayout;
use super::parts::PartKind;
use super::host::{
    AllowAll, Authorizer, Clock, GateResult, NoTools, Op, Outcome, Packs, Placement, RunStore,
    SystemClock, Tools,
};
use super::run::{
    Actor, BoundSession, CheckRec, CheckStatus, ConfirmRec, ForcedRec, History, ParentRef, RunQuery, RunRecord,
    RunStatus, RunSummary, RunView, StationStatus, TaskStatus, Trigger, Workspace, WorktreeOutcome,
    WorktreeRec,
};
use super::txn::{apply_inputs, check_output, new_record, new_token, Txn};
use super::validate::{validate, validate_yaml, Problem};
use super::{FlowError, Result};

/// The lease an auto-claimed task gets, unless [`Engine::with_lease_ms`] says otherwise.
pub const DEFAULT_LEASE_MS: u64 = 10 * 60 * 1000;
/// How often an operation is recomputed after a rev conflict before giving up, pausing a little
/// longer before each try ([`back_off`]): together some quarter of a second.
pub const DEFAULT_RETRIES: usize = 10;
/// The longest lease anyone gets, whatever they ask for: a day.
pub const MAX_LEASE_MS: u64 = 24 * 60 * 60 * 1000;
/// How deep child runs may nest; a deeper spawn fails its task.
pub const MAX_SUBFLOW_DEPTH: usize = 8;
/// The most tasks a `foreach` station may fan out to; a longer list leaves it unmet.
pub const MAX_FOREACH_ITEMS: usize = 1000;

/// Starting a run.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CreateIn {
    pub flow: String,
    pub subject: String,
    #[serde(default)]
    pub inputs: Value,
    #[serde(default)]
    pub title: Option<String>,
    /// Recorded only. Children the kernel spawns for subflow tasks set it themselves.
    #[serde(default)]
    pub parent: Option<ParentRef>,
    /// The project the run works in: an absolute directory. That it exists, and that whoever
    /// starts the run may use it, is the host's to check.
    #[serde(default)]
    pub project_root: Option<String>,
    /// Where it works; absent: the project when there is one, else a scratch directory.
    #[serde(default)]
    pub workspace: Option<Workspace>,
    /// Where its deliverables go, as the host resolved it: an absolute directory, or one relative
    /// to where the run works (`Engine::workspace_for`). Recorded absolute when that is known.
    #[serde(default)]
    pub output_dir: Option<String>,
    /// How it came to be started; absent: by hand, by whoever starts it.
    #[serde(default)]
    pub trigger: Option<Trigger>,
    /// Where else the main session is shown — a place the host names (Harnix: a space besides the
    /// flow's own); recorded, the host shows the session there once it is opened.
    #[serde(default)]
    pub shown_in: Option<String>,
    /// How its stations are gone through, over what its flow (or bundle) says: `step` holds each.
    #[serde(default)]
    pub pace: Option<super::def::Pace>,
    /// How the starter chose the flow, when it says: `triage` (a model judged the inputs by the
    /// bundle's triage skill) and why. A start naming a bundle is routed whatever this says; the
    /// run records how ([`RunRecord::routed`]).
    #[serde(default)]
    pub routed: Option<super::run::RoutedRec>,
}

/// What the host made ready for a run before starting it ([`Engine::create_prepared`]): the id it
/// allocated ([`Engine::alloc_id`]) and the worktree it made under that id. Neither is on the
/// wire: only the host that made them can say them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Prepared {
    pub id: Option<String>,
    pub worktree: Option<WorktreeRec>,
    /// The commit the workspace stands at (`RunRecord::base_commit`), when the host looked: git is
    /// the runner's, so the kernel cannot say it. A worktree's own base is taken when this is none.
    pub base_commit: Option<String>,
    /// The bundle's settings as the host read them from the project (`bundle.yaml`'s `settings`,
    /// its file merged over its defaults): files are the host's to read. None: the defaults.
    pub settings: Option<Value>,
}

/// Where a new run works and how it came to be, checked.
struct Place {
    project_root: Option<String>,
    workspace: Workspace,
    output_dir: Option<String>,
    trigger: Trigger,
    shown_in: Option<String>,
    worktree: Option<WorktreeRec>,
    base_commit: Option<String>,
}

impl Place {
    fn apply(&self, rec: &mut RunRecord) {
        rec.project_root = self.project_root.clone();
        rec.workspace = self.workspace;
        rec.output_dir = self.output_dir.clone();
        rec.trigger = self.trigger.clone();
        rec.shown_in = self.shown_in.clone();
        rec.worktree = self.worktree.clone();
        rec.base_commit = self.base_commit.clone().or_else(|| self.worktree.as_ref().map(|w| w.base.clone()));
    }
}

/// A start's project, workspace, output directory and trigger, as the run will hold them: the
/// root absolute (kept as given, but for trailing `/`s), a workspace in the project only with one
/// (the start's, else the flow's, else the project itself).
fn placement(input: &CreateIn, by: &Actor, def: &FlowDef, worktree: Option<WorktreeRec>, base_commit: Option<String>) -> Result<Place> {
    let project_root = project_root_of(input)?;
    let workspace = Workspace::chosen(input.workspace, def.workspace, project_root.as_deref());
    if workspace.in_project() && project_root.is_none() {
        return invalid(format!("workspace {} needs a project_root", workspace.as_str()));
    }
    Ok(Place {
        project_root,
        workspace,
        output_dir: input.output_dir.clone().filter(|d| !d.trim().is_empty()),
        trigger: input.trigger.clone().unwrap_or_else(|| Trigger::manual(by.clone())),
        shown_in: input.shown_in.clone().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
        worktree: worktree.filter(|_| workspace == Workspace::Worktree),
        base_commit: base_commit.filter(|_| workspace.in_project()),
    })
}

/// A start's project as the run will hold it: absolute, kept as given but for trailing `/`s.
fn project_root_of(input: &CreateIn) -> Result<Option<String>> {
    match input.project_root.as_deref().map(str::trim) {
        None | Some("") => Ok(None),
        Some(r) if !std::path::Path::new(r).is_absolute() => invalid(format!("project_root {r:?} is not an absolute path")),
        Some(r) => Ok(Some(super::run::trim_root(r).to_string())),
    }
}

/// The kernel. Cheap to share behind an `Arc`; it holds no state of its own.
pub struct Engine {
    pub(crate) store: Arc<dyn RunStore>,
    pub(crate) packs: Arc<dyn Packs>,
    pub(crate) auth: Arc<dyn Authorizer>,
    pub(crate) tools: Arc<dyn Tools>,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) lease_ms: u64,
    pub(crate) retries: usize,
    pub(crate) guarded: Vec<String>,
    /// Scenes whose sessions hand in with `flow_submit` rather than a structured output.
    pub(crate) submit_scenes: std::collections::BTreeSet<String>,
    /// The scene a run's main session is opened on when its flow's `main` names none.
    pub(crate) main_scene: Option<String>,
    /// Where runs' workspaces are (`${workspace}` is `<root>/<run>`); none: `${workspace}` is null.
    pub(crate) workspaces: Option<std::path::PathBuf>,
    /// Where the host keeps what the library writes for a project; none: no worktrees, no
    /// process directories, no project packs.
    pub(crate) layout: Option<ProjectLayout>,
}

/// Run `$body` in a fresh transaction `$t`, commit, and retry the whole thing on a conflict.
macro_rules! transact {
    ($eng:expr, $by:expr, |$t:ident| $body:block) => {{
        let eng: &Engine = $eng;
        let by: Actor = $by;
        let mut tries = 0usize;
        loop {
            let mut $t = Txn::new(eng, by.clone());
            let value: Result<Value> = async { $body }.await;
            match $t.commit(value?).await {
                Ok(o) => break Ok(o),
                Err(FlowError::Conflict(m)) => {
                    tries += 1;
                    if tries >= eng.retries {
                        break Err(FlowError::Conflict(m));
                    }
                    $crate::kernel::engine::back_off(tries).await;
                }
                Err(e) => break Err(e),
            }
        }
    }};
}
// The operations of `items.rs` and `handin.rs` are transactions like these.
pub(crate) use transact;

/// The pause before a transaction that lost to a concurrent commit tries again: 2 ms, doubling, at
/// most 50. Not straight away: a station's gates commit one after another for some 150 ms, and a
/// turn that settles then (a hand-in ends it) lost five tries in a row to them, its tokens with
/// it. Outside a Tokio runtime (the kernel alone) it tries again at once.
pub(crate) async fn back_off(tries: usize) {
    let ms = (2u64 << (tries.saturating_sub(1)).min(5)).min(50);
    if tokio::runtime::Handle::try_current().is_ok() {
        tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
    }
}

fn invalid<T>(m: impl Into<String>) -> Result<T> {
    Err(FlowError::Invalid(m.into()))
}

/// Whether something may still be done with `rec`'s worktree: the run is over, the worktree its
/// own, and not merged or discarded yet (a kept branch may still be either).
pub fn worktree_may_end(rec: &RunRecord) -> Result<&WorktreeRec> {
    let Some(w) = rec.worktree.as_ref().filter(|_| rec.workspace == Workspace::Worktree) else {
        return invalid(format!("run {} does not work in a worktree", rec.id));
    };
    if let Some(p) = &rec.parent {
        if w.fork.is_some() {
            return invalid(format!("run {} works in a worktree of its own forked from its parent run {}'s: it is merged back into {} when it delivers, else its branch {} is kept", rec.id, p.run, p.run, w.branch));
        }
        return invalid(format!("run {} works in the worktree of its parent run {}: decide there", rec.id, p.run));
    }
    if rec.is_active() {
        return invalid(format!("run {} is still going: its worktree is decided once it is over", rec.id));
    }
    if let Some(o) = w.outcome.as_ref().filter(|_| w.settled()) {
        return invalid(format!("the worktree of run {} was {} already", rec.id, o.kind.as_str()));
    }
    Ok(w)
}

impl Engine {
    pub fn new(store: Arc<dyn RunStore>, packs: Arc<dyn Packs>) -> Self {
        Self {
            store,
            packs,
            auth: Arc::new(AllowAll),
            tools: Arc::new(NoTools),
            clock: Arc::new(SystemClock),
            lease_ms: DEFAULT_LEASE_MS,
            retries: DEFAULT_RETRIES,
            guarded: vec![],
            submit_scenes: Default::default(),
            main_scene: None,
            workspaces: None,
            layout: None,
        }
    }

    /// Where runs' workspaces are: `${workspace}` of a run is `<root>/<run>` (made safe).
    pub fn with_workspaces(mut self, root: impl Into<std::path::PathBuf>) -> Self {
        self.workspaces = Some(root.into());
        self
    }

    /// Where the host keeps what the library writes for a project: its data directory's name,
    /// where runs' worktrees go and their branches' prefix.
    pub fn with_layout(mut self, layout: ProjectLayout) -> Self {
        self.layout = Some(layout);
        self
    }

    /// The host's layout, if it gave one.
    pub fn layout(&self) -> Option<&ProjectLayout> {
        self.layout.as_ref()
    }

    /// Where a run's worktree goes, if the application makes them.
    pub fn worktree_dir(&self, run: &str) -> Option<std::path::PathBuf> {
        self.layout.as_ref().map(|l| l.worktree_dir(run))
    }

    /// A run's scratch directory, if the application keeps them: where a run of no project works.
    pub fn workspace(&self, run: &str) -> Option<std::path::PathBuf> {
        self.workspaces
            .as_ref()
            .map(|r| super::refs::workspace_of(r, run))
    }

    /// Where a run works (`${workspace}`): a task's project, or the project's place in its
    /// worktree (the one the run records, else where the application's worktrees go) — else its
    /// scratch directory.
    pub fn workspace_for(&self, rec: &RunRecord) -> Option<std::path::PathBuf> {
        match (rec.workspace, &rec.project_root) {
            (Workspace::Project, Some(root)) => Some(std::path::PathBuf::from(root)),
            (Workspace::Worktree, Some(_)) => match &rec.worktree {
                Some(w) => Some(w.dir()),
                None => self.worktree_dir(&rec.id),
            },
            _ => self.workspace(&rec.id),
        }
    }

    /// The scenes whose sessions hand their output in with the native tool `flow_submit` (the
    /// module's wrapped `flow-*` scenes). Every other session task hands in by structured
    /// output: its station's contract is the session's `output_schema`.
    pub fn with_submit_scenes<I, S>(mut self, scenes: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.submit_scenes = scenes.into_iter().map(Into::into).collect();
        self
    }

    /// The scene a run's main session is opened on when its flow's `main` names none.
    pub fn with_main_scene(mut self, scene: impl Into<String>) -> Self {
        self.main_scene = Some(scene.into());
        self
    }

    /// That scene.
    pub fn main_scene(&self) -> Option<&str> {
        self.main_scene.as_deref()
    }

    /// Where `rec`'s main session goes and the scene it is opened on: its flow's `main`, the
    /// `params` resolved against the run, and [`Engine::main_scene`] when it names none.
    pub fn main_placement(&self, rec: &RunRecord) -> (Placement, Option<String>) {
        crate::kernel::work::main_of(rec, self.main_scene())
    }

    /// The tools the host refuses as writes unless a station lists them.
    pub fn guarded(&self) -> &[String] {
        &self.guarded
    }

    /// [`crate::dispatched_work`] with this engine's view of how each scene hands in.
    pub fn dispatched_work(&self, rec: &RunRecord, now: u64) -> Vec<super::host::WorkItem> {
        super::work::dispatched_work_with(rec, self, now)
    }

    pub fn with_authorizer(mut self, a: Arc<dyn Authorizer>) -> Self {
        self.auth = a;
        self
    }

    pub fn with_tools(mut self, t: Arc<dyn Tools>) -> Self {
        self.tools = t;
        self
    }

    pub fn with_clock(mut self, c: Arc<dyn Clock>) -> Self {
        self.clock = c;
        self
    }

    /// The lease of tasks the kernel claims for its dispatcher.
    pub fn with_lease_ms(mut self, ms: u64) -> Self {
        self.lease_ms = ms.clamp(1, MAX_LEASE_MS);
        self
    }

    /// The tools the host refuses as writes unless a station lists them (`prefix*` matches a
    /// group): named in the protocol layer, so a session is told the truth about them.
    pub fn with_guarded(mut self, tools: Vec<String>) -> Self {
        self.guarded = tools;
        self
    }

    pub fn with_retries(mut self, n: usize) -> Self {
        self.retries = n.max(1);
        self
    }

    pub fn store(&self) -> &Arc<dyn RunStore> {
        &self.store
    }

    pub fn packs(&self) -> &Arc<dyn Packs> {
        &self.packs
    }

    /// The packs a run in `project_root` sees: the project's own over these when the packs
    /// bring them (`Packs::project`); these without a project.
    pub fn packs_for(&self, project_root: Option<&str>) -> Arc<dyn Packs> {
        project_root
            .map(str::trim)
            .filter(|r| !r.is_empty())
            .and_then(|r| self.packs.project(r))
            .unwrap_or_else(|| self.packs.clone())
    }

    /// [`Engine::packs_for`] the project a run works in (these, for a run not found).
    pub async fn packs_for_run(&self, run: &str) -> Arc<dyn Packs> {
        match self.store.load(run).await {
            Ok(Some(rec)) => self.packs_for(rec.project_root.as_deref()),
            _ => self.packs.clone(),
        }
    }

    pub fn clock(&self) -> &Arc<dyn Clock> {
        &self.clock
    }

    /// Ask the authorizer whether `by` may do `op` (on `run`): what every operation here asks
    /// first, for a host to ask before what it does itself (the authoring tools' reads).
    pub fn authorize(&self, op: &Op, by: &Actor, run: Option<&RunRecord>) -> Result<()> {
        self.auth.check(op, by, run).map_err(FlowError::Denied)
    }

    // ── reads ────────────────────────────────────────────────────────────────

    /// Every structural problem of a definition text.
    pub async fn validate(&self, yaml: &str) -> Vec<Problem> {
        validate_yaml(yaml, self.packs.as_ref())
    }

    /// A run with its pinned definition and, per open station, what is not met — as anyone may
    /// read it: lease tokens are removed.
    pub async fn get(&self, run: &str) -> Result<RunView> {
        Ok(view(self.record(run).await?))
    }

    /// The whole record, lease tokens included: for the host's own dispatcher, never for
    /// someone else to read.
    pub async fn record(&self, run: &str) -> Result<RunRecord> {
        self.store
            .load(run)
            .await?
            .ok_or_else(|| FlowError::NotFound(format!("run {run}")))
    }

    pub async fn list(&self, q: RunQuery) -> Result<Vec<RunSummary>> {
        Ok(self.store.list(&q).await?)
    }

    /// A run's history, oldest first. A run that does not exist is not found, as for `get`: an
    /// empty history is a run that has done nothing yet, not a run that is not there.
    pub async fn history(&self, run: &str) -> Result<Vec<History>> {
        self.record(run).await?;
        Ok(self.store.history(run).await?)
    }

    // ── definitions (xops-02) ───────────────────────────────────────────────

    /// How a session task of `scene` hands in.
    pub fn delivery_of(&self, scene: &str) -> super::host::Delivery {
        if self.submit_scenes.contains(scene) {
            super::host::Delivery::FlowSubmit
        } else {
            super::host::Delivery::StructuredOutput
        }
    }

    /// Save a definition in the writable packs, once it validates against the whole catalog: a
    /// text with any problem is not saved, and the problems are the error. Runs already started
    /// keep the definition they pinned. `value`: `{name, digest, origin}`.
    pub async fn save_flow(&self, yaml: &str, by: Actor) -> Result<Value> {
        self.save_flow_in(self.packs.as_ref(), yaml, by).await
    }

    /// [`Engine::save_flow`] in other packs: a project's ([`Engine::packs_for`]).
    pub async fn save_flow_in(&self, packs: &dyn Packs, yaml: &str, by: Actor) -> Result<Value> {
        let def = FlowDef::parse(yaml)
            .map_err(|e| FlowError::Invalid(format!("not a flow definition: {e}")))?;
        self.authorize(
            &Op::EditFlow {
                flow: def.name.clone(),
            },
            &by,
            None,
        )?;
        if !packs.writable() {
            return invalid("the flow packs are read-only");
        }
        check_def(&def, packs)?;
        let digest = packs.save_flow(yaml).map_err(FlowError::Invalid)?;
        Ok(json!({"name": def.name, "digest": digest, "origin": packs.origin(&def.name)}))
    }

    /// Delete a saved definition: a user's flow is gone, an override gives way to the built-in
    /// one. A built-in flow cannot be deleted. `value`: `{name, origin}` (`origin` of what is
    /// offered under the name now, `null` when nothing is).
    pub async fn delete_flow(&self, name: &str, by: Actor) -> Result<Value> {
        self.delete_flow_in(self.packs.as_ref(), name, by).await
    }

    /// [`Engine::delete_flow`] in other packs: a project's.
    pub async fn delete_flow_in(&self, packs: &dyn Packs, name: &str, by: Actor) -> Result<Value> {
        self.authorize(&Op::EditFlow { flow: name.into() }, &by, None)?;
        if !packs.writable() {
            return invalid("the flow packs are read-only");
        }
        if packs.flow_text(name).is_none() && packs.flow(name).is_none() {
            return Err(FlowError::NotFound(format!("flow {name}")));
        }
        packs.delete_flow(name).map_err(FlowError::Invalid)?;
        let origin = packs.flow(name).map(|_| packs.origin(name));
        Ok(json!({"name": name, "origin": origin}))
    }

    /// Save a part (a skill, rule, policy, gate or hook) in the writable packs, once it is sound
    /// on its own: a text with any problem is not saved, and the problems are the error.
    /// `value`: `{kind, name, digest, origin, broken: [{flow, problems}]}` — `broken`, the flows
    /// using it that are not valid now.
    pub async fn save_part(&self, kind: PartKind, name: &str, text: &str, by: Actor) -> Result<Value> {
        self.save_part_in(self.packs.as_ref(), kind, name, text, by).await
    }

    /// [`Engine::save_part`] in other packs: a project's.
    pub async fn save_part_in(
        &self,
        packs: &dyn Packs,
        kind: PartKind,
        name: &str,
        text: &str,
        by: Actor,
    ) -> Result<Value> {
        self.authorize(&Op::EditPart { kind, name: name.into() }, &by, None)?;
        if !packs.writable() {
            return invalid("the flow packs are read-only");
        }
        let problems = super::validate::part_problems(kind, name, text, packs);
        if !problems.is_empty() {
            return invalid(format!("{kind} {name}: {}", problems.join("; ")));
        }
        let digest = packs.save_part(kind, name, text).map_err(FlowError::Invalid)?;
        Ok(json!({
            "kind": kind, "name": name, "digest": digest,
            "origin": packs.part_origin(kind, name),
            "broken": broken_by(packs, kind, name),
        }))
    }

    /// Delete a saved part: a user's is gone, an override gives way to the built-in one.
    /// `value`: `{kind, name, origin, broken}` (`origin` of what is offered under the name now,
    /// `null` when nothing is).
    pub async fn delete_part(&self, kind: PartKind, name: &str, by: Actor) -> Result<Value> {
        self.delete_part_in(self.packs.as_ref(), kind, name, by).await
    }

    /// [`Engine::delete_part`] in other packs: a project's.
    pub async fn delete_part_in(&self, packs: &dyn Packs, kind: PartKind, name: &str, by: Actor) -> Result<Value> {
        self.authorize(&Op::EditPart { kind, name: name.into() }, &by, None)?;
        if !packs.writable() {
            return invalid("the flow packs are read-only");
        }
        if packs.part(kind, name).is_none() {
            return Err(FlowError::NotFound(format!("{kind} {name}")));
        }
        packs.delete_part(kind, name).map_err(FlowError::Invalid)?;
        let origin = packs.part(kind, name).map(|_| packs.part_origin(kind, name));
        Ok(json!({"kind": kind, "name": name, "origin": origin, "broken": broken_by(packs, kind, name)}))
    }

    // ── runs ─────────────────────────────────────────────────────────────────

    /// Whether `by` may start this run: what [`Engine::create`] asks first, for a host that does
    /// something on its behalf before (makes the run's output directory).
    pub fn may_create(&self, input: &CreateIn, by: &Actor) -> Result<()> {
        self.authorize(
            &Op::Create {
                flow: input.flow.clone(),
                subject: input.subject.clone(),
            },
            by,
            None,
        )
    }

    /// An id for a run of `flow` not started yet: for a host that makes something under it first
    /// ([`Prepared`]). An id never used is skipped, never handed out again.
    pub async fn alloc_id(&self, flow: &str, project_root: Option<&str>) -> Result<String> {
        let (def, _) = self
            .packs_for(project_root)
            .flow(flow)
            .ok_or_else(|| FlowError::NotFound(format!("flow {flow}")))?;
        Ok(self.store.alloc_id(&id_base(&def.name)).await?)
    }

    /// Start a run of a pack's flow; the definition is validated and pinned.
    /// `value`: `{run}`.
    pub async fn create(&self, input: CreateIn, by: Actor) -> Result<Outcome> {
        self.create_prepared(input, by, Prepared::default()).await
    }

    /// [`Engine::create`] under the id the host allocated, with the worktree it made: what a run in
    /// a worktree is started with.
    pub async fn create_prepared(&self, input: CreateIn, by: Actor, prepared: Prepared) -> Result<Outcome> {
        self.may_create(&input, &by)?;
        // In a project, its own flows and parts over the application's.
        let packs = self.packs_for(project_root_of(&input)?.as_deref());
        // A bundle's name is the flow it routes to; that one is asked about too.
        let named = input.flow.clone();
        let input = super::route::resolve(packs.as_ref(), input)?;
        if input.flow != named {
            self.may_create(&input, &by)?;
        }
        let (def, digest) = packs
            .flow(&input.flow)
            .ok_or_else(|| FlowError::NotFound(format!("flow {}", input.flow)))?;
        check_def(&def, packs.as_ref())?;
        let settings = pinned_settings(&def, packs.as_ref(), prepared.settings.clone())?;
        let inputs = apply_inputs(&def, &input.inputs).map_err(FlowError::Invalid)?;
        let place = placement(&input, &by, &def, prepared.worktree.clone(), prepared.base_commit.clone())?;
        transact!(self, by.clone(), |t| {
            let id = match &prepared.id {
                Some(id) => id.clone(),
                None => self.store.alloc_id(&id_base(&def.name)).await?,
            };
            let mut parts = super::parts::pin(&def, packs.as_ref());
            parts.settings = settings.clone();
            let mut rec = new_record(
                id.clone(),
                def.clone(),
                parts,
                digest.clone(),
                input.title.clone().unwrap_or_default(),
                input.subject.clone(),
                inputs.clone(),
                by.clone(),
                t.fx.now,
                input.parent.clone(),
            );
            place.apply(&mut rec);
            rec.governed = packs.governed(&def.name);
            rec.pace = super::route::pace_of(&def, packs.as_ref(), input.pace);
            rec.routed = input.routed.clone();
            // A relative output directory is taken where the run works: a run of no project's own
            // directory is known only once it has its id.
            if let Some(d) = rec.output_dir.clone().filter(|d| !std::path::Path::new(d).is_absolute()) {
                if let Some(base) = self.workspace_for(&rec) {
                    rec.output_dir = Some(base.join(d).to_string_lossy().into_owned());
                }
            }
            // A bundle's flow works in the run's own directory, and keeps what lasts in its bundle's
            // (in Conix: docs/design/layout.md §3).
            if let (Some(layout), Some(bundle), Some(base)) = (self.layout(), rec.def.bundle.clone(), self.workspace_for(&rec)) {
                if let (Some(run_dir), Some(data)) = (layout.run_dir(&base, &id), layout.bundle_data_dir(&base, &bundle)) {
                    if rec.output_dir.is_none() {
                        rec.output_dir = Some(run_dir.to_string_lossy().into_owned());
                    }
                    rec.data_dir = Some(data.to_string_lossy().into_owned());
                }
            }
            t.insert_new(rec);
            t.m(&id).created();
            t.fx.advance.insert(id.clone());
            t.settle().await?;
            Ok(json!({"run": id}))
        })
    }

    /// Record what became of a run's worktree, once the host did it: the run is over, has a
    /// worktree of its own (not its parent's) that is not merged or discarded yet. `value`:
    /// `{run, worktree}`.
    pub async fn worktree_ended(&self, run: &str, outcome: WorktreeOutcome, by: Actor) -> Result<Outcome> {
        transact!(self, by.clone(), |t| {
            t.load(run).await?;
            let rec = t.get(run);
            worktree_may_end(rec)?;
            self.authorize(&Op::Worktree { action: outcome.kind.as_str().to_string() }, &by, Some(rec))?;
            let mut m = t.m(run);
            let detail = serde_json::to_value(&outcome).unwrap_or(Value::Null);
            if let Some(w) = m.rec.worktree.as_mut() {
                w.outcome = Some(outcome.clone());
            }
            m.log("worktree", None, None, detail);
            Ok(json!({"run": run, "worktree": m.rec.worktree}))
        })
    }

    /// Cancel a run, its in-flight tasks and its child runs.
    pub async fn cancel(&self, run: &str, reason: &str, by: Actor) -> Result<Outcome> {
        transact!(self, by.clone(), |t| {
            t.load(run).await?;
            if !t.get(run).is_active() {
                return invalid(format!("run {run} is not active"));
            }
            self.authorize(&Op::Cancel, &by, Some(t.get(run)))?;
            t.m(run).cancel_run(reason);
            t.settle().await?;
            Ok(json!({"run": run}))
        })
    }

    /// Pause a run (xops-03 §3): what is in hand runs to its end and is recorded, and its
    /// station is judged as ever; nothing new is entered or dispatched until [`Engine::resume`].
    pub async fn pause(&self, run: &str, by: Actor) -> Result<Outcome> {
        transact!(self, by.clone(), |t| {
            t.load(run).await?;
            let rec = t.get(run);
            if !rec.is_active() {
                return invalid(format!("run {run} is not active"));
            }
            if rec.paused.is_some() {
                return invalid(format!("run {run} is paused already"));
            }
            self.authorize(&Op::Pause, &by, Some(rec))?;
            let mut m = t.m(run);
            let at = m.fx.now;
            m.rec.paused = Some(super::run::PauseRec { by: by.clone(), at });
            m.emit("run.paused", None, None, Value::Null);
            m.log("pause", None, None, Value::Null);
            Ok(json!({"run": run}))
        })
    }

    /// Carry on with a paused run: enter and dispatch what waited.
    pub async fn resume(&self, run: &str, by: Actor) -> Result<Outcome> {
        transact!(self, by.clone(), |t| {
            t.load(run).await?;
            let rec = t.get(run);
            if !rec.is_paused() {
                return invalid(format!("run {run} is not paused"));
            }
            self.authorize(&Op::Resume, &by, Some(rec))?;
            let mut m = t.m(run);
            m.rec.paused = None;
            m.emit("run.resumed", None, None, Value::Null);
            m.log("resume", None, None, Value::Null);
            // A station entered while paused with nothing to do has not been judged yet.
            let unjudged: Vec<String> = m
                .rec
                .stations
                .iter()
                .filter(|(_, s)| {
                    s.status == StationStatus::Working
                        && s.tasks.is_empty()
                        && !s.checks.iter().any(|c| c.round == s.round)
                })
                .map(|(id, _)| id.clone())
                .collect();
            for sid in &unjudged {
                m.judge_later(sid);
            }
            m.advance_later();
            t.settle().await?;
            Ok(json!({"run": run}))
        })
    }

    /// Count a turn's tokens (xops-03 §4): on the task it worked on, or — no task — on the
    /// run's other turns. No history: it is bookkeeping, not a step of the run. A task of
    /// another round or gone counts as the run's.
    pub async fn account(
        &self,
        run: &str,
        task: Option<(&str, &str)>,
        usage: super::run::Usage,
    ) -> Result<Outcome> {
        transact!(self, Actor::flow("dispatch"), |t| {
            t.load(run).await?;
            let mut m = t.m(run);
            let counted = match task {
                Some((sid, tid)) => match m.task_mut(sid, tid) {
                    Some(tr) => {
                        tr.usage.add(&usage);
                        true
                    }
                    None => false,
                },
                None => false,
            };
            if !counted {
                m.rec.usage_other.add(&usage);
            }
            Ok(json!({"run": run}))
        })
    }

    /// A call of a task's turn held for a person (`ask`: the tool and why), or no longer held
    /// (`None`) — xops-04 §3. While held the run waits for `approval`; holding emits
    /// `task.asking`. Only under the claim `token`: a task claimed again is left alone.
    pub async fn asking(
        &self,
        run: &str,
        station: &str,
        task: &str,
        token: &str,
        ask: Option<(String, String)>,
    ) -> Result<Outcome> {
        transact!(self, Actor::flow("dispatch"), |t| {
            t.load(run).await?;
            let now = t.fx.now;
            let mut m = t.m(run);
            let Some(tr) = m.task_mut(station, task) else {
                return Ok(json!({"run": run}));
            };
            // Only the claim it was asked under: a new attempt starts with nothing held.
            if tr.lease.as_ref().is_none_or(|l| l.token != token) {
                return Ok(json!({"run": run}));
            }
            if tr.status != TaskStatus::Claimed {
                tr.asking = None;
                return Ok(json!({"run": run}));
            }
            let data = match ask.clone() {
                Some((tool, reason)) => {
                    let data = json!({"tool": tool, "reason": reason});
                    tr.asking = Some(super::run::AskRec { tool, reason, since: now });
                    Some(data)
                }
                None => {
                    tr.asking = None;
                    None
                }
            };
            if let Some(d) = data {
                m.emit("task.asking", Some(station), Some(task), d);
            }
            Ok(json!({"run": run}))
        })
    }

    /// Give back a dispatched claim nothing was done under (a task that waited for its session
    /// while the run was paused): the task is ready again, the attempt not counted,
    /// and it is dispatched again once the run goes on.
    pub async fn requeue(&self, run: &str, station: &str, task: &str, token: &str) -> Result<Outcome> {
        transact!(self, Actor::flow("dispatch"), |t| {
            t.load(run).await?;
            let now = t.fx.now;
            let rec = t.get(run);
            let (_, st) = open_station(rec, station)?;
            claimed(st, station, task, token, now)?;
            let mut m = t.m(run);
            if let Some(tr) = m.task_mut(station, task) {
                tr.status = TaskStatus::Ready;
                tr.lease = None;
                tr.attempt = tr.attempt.saturating_sub(1);
                tr.started_at = None;
            }
            m.emit("task.ready", Some(station), Some(task), Value::Null);
            m.log("requeue", Some(station), Some(task), Value::Null);
            m.advance_later();
            t.settle().await?;
            Ok(json!({"run": run}))
        })
    }

    /// Record the run's main session (xops-03 §1), opened before any task needed it, with what
    /// the host opened it with (`BoundSession::opened_with`).
    pub async fn attach_main(&self, run: &str, session: &str, opened_with: Value) -> Result<Outcome> {
        transact!(self, Actor::flow("dispatch"), |t| {
            t.load(run).await?;
            let mut m = t.m(run);
            if m.rec.main_session() == Some(session) {
                return Ok(json!({"run": run, "changed": false}));
            }
            m.rec.session_keys.insert(
                super::def::MAIN_SESSION_KEY.to_string(),
                BoundSession { id: session.to_string(), opened_with: opened_with.clone() },
            );
            m.log("attach_main", None, None, json!({"session": session}));
            Ok(json!({"run": run, "changed": true}))
        })
    }

    /// Record where the run was archived and the digest of its `record.json` (`RunRecord::archive`).
    /// Not an event: nothing a hook or a person is told.
    pub async fn note_archive(&self, run: &str, archive: super::run::ArchiveRef) -> Result<Outcome> {
        transact!(self, Actor::flow("archive"), |t| {
            t.load(run).await?;
            let mut m = t.m(run);
            m.log("archived", None, None, json!({"dir": archive.dir, "record_sha256": archive.record_sha256}));
            m.rec.archive = Some(archive.clone());
            Ok(json!({"run": run}))
        })
    }

    /// Record a process started for the run (in Conix; docs/design/flows.md §7.14): a command
    /// gate's, a plan's run, a `flow.exec` — what ran, where, under what, how it ended (`detail`).
    /// Whatever the run's status: a process started for it is the run's to account for. Not an
    /// event.
    pub async fn note_exec(&self, run: &str, station: Option<&str>, task: Option<&str>, detail: Value) -> Result<Outcome> {
        transact!(self, Actor::flow("exec"), |t| {
            t.load(run).await?;
            let mut m = t.m(run);
            m.log("exec", station, task, detail.clone());
            Ok(json!({"run": run}))
        })
    }

    /// Judge again every open station whose tasks are settled (tool gates are called again).
    pub async fn evaluate(&self, run: &str) -> Result<Outcome> {
        transact!(self, Actor::flow("evaluate"), |t| {
            t.load(run).await?;
            let rec = t.get(run);
            if !rec.is_active() {
                return Ok(json!({"run": run}));
            }
            let open: Vec<String> = rec
                .stations
                .iter()
                .filter(|(_, s)| matches!(s.status, StationStatus::Working | StationStatus::Unmet))
                .map(|(id, _)| id.clone())
                .collect();
            let mut m = t.m(run);
            for s in &open {
                m.judge_later(s);
            }
            m.advance_later();
            t.settle().await?;
            Ok(json!({"run": run}))
        })
    }

    /// Lease expiry over every active run whose earliest lease has run out. A run that fails
    /// is skipped (its error is in `Err` only when listing the runs fails); the others go on.
    pub async fn tick(&self) -> Result<Vec<Outcome>> {
        let now = self.clock.now_ms();
        let due: Vec<String> = self
            .store
            .list(&RunQuery {
                status: Some(RunStatus::Active),
                ..Default::default()
            })
            .await?
            .into_iter()
            .filter(|s| s.next_expiry.is_some_and(|u| u <= now))
            .map(|s| s.id)
            .collect();
        let mut out = vec![];
        for run in due {
            let o = transact!(self, Actor::flow("clock"), |t| {
                t.load(&run).await?;
                if t.get(&run).is_active() && t.m(&run).expire() {
                    t.fx.advance.insert(run.clone());
                    t.settle().await?;
                }
                Ok(json!({"run": run}))
            });
            if let Ok(o) = o {
                if !o.events.is_empty() {
                    out.push(o);
                }
            }
        }
        Ok(out)
    }

    // ── tasks ────────────────────────────────────────────────────────────────

    /// Claim an external task. `value`: `{token, until}`.
    pub async fn claim(
        &self,
        run: &str,
        station: &str,
        task: &str,
        by: Actor,
        lease_ms: u64,
    ) -> Result<Outcome> {
        transact!(self, by.clone(), |t| {
            t.load(run).await?;
            let rec = t.get(run);
            let (def, st) = open_station(rec, station)?;
            if st.status != StationStatus::Working {
                return invalid(format!("station {station} is {:?}, not working", st.status));
            }
            if rec.is_paused() {
                return invalid(format!("run {run} is paused: nothing new is taken on"));
            }
            let spec = def
                .station(station)
                .and_then(|s| s.task_spec(task))
                .ok_or_else(|| FlowError::NotFound(format!("task {station}/{task}")))?;
            let who = match &spec.executor {
                super::def::Executor::External { who } => who.clone(),
                e => {
                    return invalid(format!(
                        "a {} task is dispatched by the flow, not claimed",
                        e.kind()
                    ))
                }
            };
            let tr = st
                .task(task)
                .ok_or_else(|| FlowError::NotFound(format!("task {station}/{task}")))?;
            if tr.status != TaskStatus::Ready {
                return Err(FlowError::Lease(format!(
                    "task {station}/{task} is {:?}, not ready",
                    tr.status
                )));
            }
            if super::items::waits(st, tr) {
                return invalid(format!("task {station}/{task} comes after items not done yet"));
            }
            if let super::def::Work::Foreach {
                max_parallel: Some(m),
                ..
            } = def
                .station(station)
                .map(|s| s.work())
                .unwrap_or(super::def::Work::None)
            {
                let busy = st
                    .tasks
                    .iter()
                    .filter(|x| x.status == TaskStatus::Claimed)
                    .count();
                if busy >= m as usize {
                    return invalid(format!(
                        "station {station} already has {busy} tasks in flight (max_parallel {m})"
                    ));
                }
            }
            self.authorize(
                &Op::Claim {
                    station: station.into(),
                    task: task.into(),
                    who,
                },
                &by,
                Some(rec),
            )?;
            let token = new_token();
            let now = t.fx.now;
            let until = now.saturating_add(lease_ms.clamp(1, MAX_LEASE_MS));
            let mut m = t.m(run);
            let attempt = {
                let Some(tr) = m.task_mut(station, task) else {
                    return invalid("task vanished");
                };
                tr.status = TaskStatus::Claimed;
                tr.attempt += 1;
                tr.started_at = Some(now);
                tr.ended_at = None;
                tr.lease = Some(super::run::Lease {
                    by: by.clone(),
                    token: token.clone(),
                    until,
                });
                tr.attempt
            };
            let data = json!({"by": by, "attempt": attempt, "until": until});
            m.emit("task.claimed", Some(station), Some(task), data.clone());
            m.log("claim", Some(station), Some(task), data);
            t.settle().await?;
            Ok(json!({"token": token, "until": until}))
        })
    }

    /// Extend a claim — or, after a submission, the window for submitting again. Only the
    /// current token, before its lease runs out, on a station still open. `value`: `{until}`.
    pub async fn heartbeat(
        &self,
        run: &str,
        station: &str,
        task: &str,
        token: &str,
        lease_ms: u64,
        by: Actor,
    ) -> Result<Outcome> {
        let outcome = transact!(self, by.clone(), |t| {
            t.load(run).await?;
            let now = t.fx.now;
            let holder = {
                let rec = t.get(run);
                let (def, st) = open_station(rec, station)?;
                if !matches!(st.status, StationStatus::Working | StationStatus::Unmet) {
                    return invalid(format!("station {station} is {:?}", st.status));
                }
                let tr = held(st, station, task, token, now)?;
                let executor = task_executor(def, station, task)?;
                hand_in_by(&executor, &by, station, task)?;
                self.authorize(
                    &Op::Heartbeat {
                        station: station.into(),
                        task: task.into(),
                        executor: executor.kind().into(),
                    },
                    &by,
                    Some(rec),
                )?;
                tr.lease.as_ref().map(|l| l.by.clone())
            };
            let until = now.saturating_add(lease_ms.clamp(1, MAX_LEASE_MS));
            let mut m = t.m(run);
            if let Some(h) = holder {
                m.by = h;
            }
            if let Some(l) = m.task_mut(station, task).and_then(|x| x.lease.as_mut()) {
                l.until = until;
            }
            // Not in the history: a claim renews itself every third of its lease for as long as
            // the task works, and a line each time grew the file without telling anyone anything.
            Ok(json!({"until": until}))
        });
        outcome.map(|o| Outcome { bookkeeping: true, ..o })
    }

    /// Hand in a task's output, checked against the station's contract. A task may hand in
    /// again under the same token until its station passes; the last output counts.
    pub async fn submit(
        &self,
        run: &str,
        station: &str,
        task: &str,
        token: &str,
        output: Value,
        by: Actor,
    ) -> Result<Outcome> {
        self.submit_with(run, station, task, token, output, by, None).await
    }

    /// [`Engine::submit`] for a sub-agent task, with the sub-agent task the output came from
    /// (`flow_submit`'s `agent_task`, as the host saw it end): kept in the task's delivery.
    #[allow(clippy::too_many_arguments)]
    pub async fn submit_from_agent(
        &self,
        run: &str,
        station: &str,
        task: &str,
        token: &str,
        output: Value,
        by: Actor,
        agent: super::run::AgentDelivery,
    ) -> Result<Outcome> {
        self.submit_with(run, station, task, token, output, by, Some(agent)).await
    }

    #[allow(clippy::too_many_arguments)]
    async fn submit_with(
        &self,
        run: &str,
        station: &str,
        task: &str,
        token: &str,
        output: Value,
        by: Actor,
        agent: Option<super::run::AgentDelivery>,
    ) -> Result<Outcome> {
        transact!(self, by.clone(), |t| {
            t.load(run).await?;
            let now = t.fx.now;
            let rec = t.get(run);
            let (def, st) = open_station(rec, station)?;
            if !matches!(st.status, StationStatus::Working | StationStatus::Unmet) {
                return invalid(format!("station {station} is {:?}", st.status));
            }
            if held(st, station, task, token, now)?.checking() {
                return invalid(format!(
                    "task {station}/{task}: what it handed in last is still being checked (task_exit); wait for the result"
                ));
            }
            let sdef = def.station(station).cloned();
            let executor = task_executor(def, station, task)?;
            hand_in_by(&executor, &by, station, task)?;
            let who = match &executor {
                super::def::Executor::External { who } => who.clone(),
                _ => None,
            };
            self.authorize(
                &Op::Submit {
                    station: station.into(),
                    task: task.into(),
                    executor: executor.kind().into(),
                    who,
                },
                &by,
                Some(rec),
            )?;
            check_output(sdef.and_then(|s| s.output).as_ref(), &output).map_err(|e| {
                FlowError::Contract(format!("output does not satisfy the contract: {e}"))
            })?;
            // Taken now, or held for the station's `task_exit` gates (`handin.rs`).
            t.m(run).hand_in(station, task, output.clone(), agent.clone()).await;
            t.settle().await?;
            let after = &t.get(run).stations[station];
            let checking = after.task(task).is_some_and(|x| x.checking());
            let sent_back = after.task(task).and_then(super::handin::sent_back);
            Ok(json!({"run": run, "station": after.status, "checking": checking, "sent_back": sent_back}))
        })
    }

    /// Report a failed attempt: dispatched again while retries remain, otherwise the task
    /// fails and its station becomes unmet.
    pub async fn fail(
        &self,
        run: &str,
        station: &str,
        task: &str,
        token: &str,
        error: &str,
        by: Actor,
    ) -> Result<Outcome> {
        transact!(self, by.clone(), |t| {
            t.load(run).await?;
            let now = t.fx.now;
            let rec = t.get(run);
            let (def, st) = open_station(rec, station)?;
            claimed(st, station, task, token, now)?;
            let executor = task_executor(def, station, task)?;
            hand_in_by(&executor, &by, station, task)?;
            self.authorize(
                &Op::Fail {
                    station: station.into(),
                    task: task.into(),
                    executor: executor.kind().into(),
                },
                &by,
                Some(rec),
            )?;
            t.m(run).task_failed(station, task, error.to_string());
            t.settle().await?;
            Ok(json!({"run": run}))
        })
    }

    /// Record the session serving a task (and its session key's binding, with what the host
    /// opened the session with: a key bound to it already keeps what it was opened with). Module
    /// use.
    #[allow(clippy::too_many_arguments)]
    pub async fn attach_session(
        &self,
        run: &str,
        station: &str,
        task: &str,
        token: &str,
        session: &str,
        session_key: Option<&str>,
        opened_with: &Value,
        by: Actor,
    ) -> Result<Outcome> {
        transact!(self, by.clone(), |t| {
            t.load(run).await?;
            let now = t.fx.now;
            let rec = t.get(run);
            let (_, st) = open_station(rec, station)?;
            claimed(st, station, task, token, now)?;
            self.authorize(
                &Op::AttachSession {
                    station: station.into(),
                    task: task.into(),
                    session: session.into(),
                },
                &by,
                Some(rec),
            )?;
            let mut m = t.m(run);
            if let Some(tr) = m.task_mut(station, task) {
                tr.session = Some(session.to_string());
            }
            if let Some(k) = session_key {
                let bound = m.rec.session_keys.get(k).is_some_and(|b| b.id == session);
                if !bound {
                    m.rec.session_keys.insert(
                        k.to_string(),
                        BoundSession { id: session.to_string(), opened_with: opened_with.clone() },
                    );
                }
            }
            m.log(
                "attach_session",
                Some(station),
                Some(task),
                json!({"session": session}),
            );
            Ok(json!({"run": run}))
        })
    }

    /// Put a failed task back to ready with a fresh retry budget.
    pub async fn retry(&self, run: &str, station: &str, task: &str, by: Actor) -> Result<Outcome> {
        transact!(self, by.clone(), |t| {
            t.load(run).await?;
            let rec = t.get(run);
            let (_, st) = open_station(rec, station)?;
            if !matches!(st.status, StationStatus::Working | StationStatus::Unmet) {
                return invalid(format!("station {station} is {:?}", st.status));
            }
            let tr = st
                .task(task)
                .ok_or_else(|| FlowError::NotFound(format!("task {station}/{task}")))?;
            if tr.status != TaskStatus::Failed {
                return invalid(format!(
                    "task {station}/{task} is {:?}, not failed",
                    tr.status
                ));
            }
            self.authorize(
                &Op::Retry {
                    station: station.into(),
                    task: task.into(),
                },
                &by,
                Some(rec),
            )?;
            let mut m = t.m(run);
            if let Some(tr) = m.task_mut(station, task) {
                tr.status = TaskStatus::Ready;
                tr.attempt = 0;
                tr.lease = None;
            }
            if let Some(s) = m.rec.stations.get_mut(station) {
                if s.status == StationStatus::Unmet {
                    s.status = StationStatus::Working;
                }
            }
            m.emit("task.ready", Some(station), Some(task), Value::Null);
            m.log("retry", Some(station), Some(task), Value::Null);
            m.advance_later();
            t.settle().await?;
            Ok(json!({"run": run}))
        })
    }

    /// Run a station's gates again: the ones of this round that did not pass (an `error` — a gate
    /// that did not get to a conclusion — or a `fail` someone has since seen to by hand). Their
    /// results are dropped and the station judged afresh, which hands them out again.
    pub async fn rerun_gates(&self, run: &str, station: &str, by: Actor) -> Result<Outcome> {
        transact!(self, by.clone(), |t| {
            t.load(run).await?;
            let rec = t.get(run);
            let (def, st) = open_station(rec, station)?;
            if !matches!(st.status, StationStatus::Working | StationStatus::Unmet) || !st.tasks_settled() {
                return invalid(format!("station {station} is not waiting on its gates"));
            }
            let sdef = def.station(station).cloned();
            // A gate, or an outside approval that could not be asked for (it errors, it never fails).
            let is_gate = |c: &CheckRec| {
                super::confirm::is_stale_check(c)
                    || c.cond
                        .and_then(|i| sdef.as_ref().and_then(|s| s.exit.get(i)))
                        .is_some_and(|e| match e {
                            ExitCond::Gate { .. } => true,
                            ExitCond::Confirm { .. } => c.status == CheckStatus::Error,
                            _ => false,
                        })
            };
            let round = st.round;
            let again: Vec<String> = st
                .checks
                .iter()
                .filter(|c| c.round == round && is_gate(c) && matches!(c.status, CheckStatus::Fail | CheckStatus::Error))
                .map(|c| c.label.clone())
                .collect();
            if again.is_empty() {
                return invalid(format!("station {station} has no gate to run again"));
            }
            self.authorize(&Op::RerunGates { station: station.into() }, &by, Some(rec))?;
            let mut m = t.m(run);
            if let Some(s) = m.rec.stations.get_mut(station) {
                s.checks.retain(|c| !(c.round == round && is_gate(c) && matches!(c.status, CheckStatus::Fail | CheckStatus::Error)));
                s.status = StationStatus::Working;
            }
            m.log("rerun_gates", Some(station), None, json!({"gates": again, "round": round}));
            m.judge_later(station);
            t.settle().await?;
            Ok(json!({"run": run, "gates": again}))
        })
    }

    // ── outside approvals ────────────────────────────────────────────────────

    /// The station's `cond` exit, a `via: mcp` confirmation, still waiting this round.
    fn waiting_approval(rec: &RunRecord, station: &str, round: u32, cond: usize) -> bool {
        let Some(st) = rec.stations.get(station) else { return false };
        let mcp = rec.def.station(station).and_then(|s| s.exit.get(cond)).is_some_and(|e| {
            matches!(e, ExitCond::Confirm { via: Some(super::def::ConfirmVia::Mcp), .. })
        });
        rec.is_active()
            && mcp
            && st.round == round
            && st.status == StationStatus::Working
            && !super::confirm::mcp_voted(st, round, cond)
    }

    /// The request for an outside approval is open: what it gave back is kept, so it is polled
    /// and not opened again. `value.applied` = false when nobody waits for it any more.
    pub async fn approval_requested(
        &self,
        run: &str,
        station: &str,
        round: u32,
        cond: usize,
        request: Value,
        link: Option<String>,
    ) -> Result<Outcome> {
        transact!(self, Actor::flow("approval"), |t| {
            t.load(run).await?;
            if !Self::waiting_approval(t.get(run), station, round, cond) {
                return Ok(json!({"applied": false}));
            }
            let now = t.fx.now;
            let mut m = t.m(run);
            let Some(s) = m.rec.stations.get_mut(station) else { return Ok(json!({"applied": false})) };
            if s.approvals.iter().any(|a| a.cond == cond && a.round == round) {
                return Ok(json!({"applied": false}));
            }
            s.approvals.push(super::run::ApprovalRec {
                cond,
                round,
                requested_at: now,
                request: request.clone(),
                link: link.clone(),
                polled_at: None,
            });
            m.log("approval_requested", Some(station), None, json!({"cond": cond, "round": round, "request": request, "link": link}));
            m.judge_later(station);
            t.settle().await?;
            Ok(json!({"applied": true}))
        })
    }

    /// An outside approval decided: recorded as a confirmation by `by` (the decider, as the
    /// approval system names them), via `mcp`, with the request's reference.
    #[allow(clippy::too_many_arguments)]
    pub async fn approval_decided(
        &self,
        run: &str,
        station: &str,
        round: u32,
        cond: usize,
        pass: bool,
        by: Actor,
        reason: Option<String>,
        reference: Option<String>,
    ) -> Result<Outcome> {
        transact!(self, Actor::flow("approval"), |t| {
            t.load(run).await?;
            if !Self::waiting_approval(t.get(run), station, round, cond) {
                return Ok(json!({"applied": false}));
            }
            let now = t.fx.now;
            // Decided by an author where the exit says not: [author]: not a vote, and nothing the
            // run can fix by itself — an error a person looks at, as a request that failed is.
            if let Some(why) = super::confirm::refused(t.get(run), station, &by) {
                let mut m = t.m(run);
                if let Some(s) = m.rec.stations.get_mut(station) {
                    for c in s.checks.iter_mut().filter(|c| c.cond == Some(cond) && c.round == round) {
                        c.status = CheckStatus::Error;
                        c.detail = why.clone();
                        c.at = now;
                    }
                }
                m.log("approval_refused", Some(station), None, json!({"cond": cond, "round": round, "by": by, "detail": why}));
                m.judge_later(station);
                t.settle().await?;
                return Ok(json!({"applied": true, "refused": why}));
            }
            let mut m = t.m(run);
            if let Some(s) = m.rec.stations.get_mut(station) {
                s.confirms.push(ConfirmRec {
                    by: by.clone(),
                    at: now,
                    round,
                    pass,
                    reason: reason.clone(),
                    via: Some(super::def::ConfirmVia::Mcp),
                    reference: reference.clone(),
                    cond: Some(cond),
                    binds: None,
                });
                if let Some(a) = s.approvals.iter_mut().find(|a| a.cond == cond && a.round == round) {
                    a.polled_at = Some(now);
                }
            }
            let data = json!({"pass": pass, "reason": reason, "round": round, "via": "mcp", "ref": reference, "by": by});
            m.emit("station.confirmed", Some(station), None, data.clone());
            m.log("confirm", Some(station), None, data);
            m.judge_later(station);
            t.settle().await?;
            Ok(json!({"applied": true}))
        })
    }

    /// An outside approval could not be asked for or read: the confirmation is an `error` until
    /// someone runs it again (`rerun_gates`).
    pub async fn approval_failed(&self, run: &str, station: &str, round: u32, cond: usize, detail: &str) -> Result<Outcome> {
        transact!(self, Actor::flow("approval"), |t| {
            t.load(run).await?;
            if !Self::waiting_approval(t.get(run), station, round, cond) {
                return Ok(json!({"applied": false}));
            }
            let now = t.fx.now;
            let mut m = t.m(run);
            if let Some(s) = m.rec.stations.get_mut(station) {
                for c in s.checks.iter_mut().filter(|c| c.cond == Some(cond) && c.round == round) {
                    c.status = CheckStatus::Error;
                    c.detail = detail.to_string();
                    c.at = now;
                }
            }
            m.log("approval_failed", Some(station), None, json!({"cond": cond, "round": round, "detail": detail}));
            m.judge_later(station);
            t.settle().await?;
            Ok(json!({"applied": true}))
        })
    }

    /// An outside approval was polled and is still open.
    pub async fn approval_polled(&self, run: &str, station: &str, round: u32, cond: usize) -> Result<Outcome> {
        transact!(self, Actor::flow("approval"), |t| {
            t.load(run).await?;
            if !Self::waiting_approval(t.get(run), station, round, cond) {
                return Ok(json!({"applied": false}));
            }
            let now = t.fx.now;
            let m = t.m(run);
            if let Some(a) = m.rec.stations.get_mut(station).and_then(|s| s.approvals.iter_mut().find(|a| a.cond == cond && a.round == round)) {
                a.polled_at = Some(now);
            }
            Ok(json!({"applied": true}))
        })
    }

    // ── stations ─────────────────────────────────────────────────────────────

    /// Confirm (`pass`) or reject a station with a `confirm` exit, once its tasks are in.
    pub async fn confirm(
        &self,
        run: &str,
        station: &str,
        pass: bool,
        reason: Option<&str>,
        by: Actor,
    ) -> Result<Outcome> {
        transact!(self, by.clone(), |t| {
            t.load(run).await?;
            let rec = t.get(run);
            let (def, st) = open_station(rec, station)?;
            let sdef = def.station(station).cloned();
            if !sdef
                .as_ref()
                .is_some_and(|s| s.exit.iter().any(|e| matches!(e, ExitCond::Confirm { .. })))
            {
                return invalid(format!("station {station} has no confirm exit"));
            }
            if !matches!(st.status, StationStatus::Working | StationStatus::Unmet)
                || !st.tasks_settled()
            {
                return invalid(format!(
                    "station {station} is not waiting for a confirmation"
                ));
            }
            self.authorize(
                &Op::Confirm {
                    station: station.into(),
                    pass,
                    who: sdef.and_then(|s| s.confirm_who()),
                },
                &by,
                Some(rec),
            )?;
            if let Some(why) = super::confirm::refused(rec, station, &by) {
                return Err(FlowError::Denied(why));
            }
            let now = t.fx.now;
            let mut m = t.m(run);
            let round = m.rec.stations[station].round;
            if let Some(s) = m.rec.stations.get_mut(station) {
                s.confirms.push(ConfirmRec {
                    by: by.clone(),
                    at: now,
                    round,
                    pass,
                    reason: reason.map(String::from),
                    via: None,
                    reference: None,
                    cond: None,
                    binds: None,
                });
            }
            let data = json!({"pass": pass, "reason": reason, "round": round});
            m.emit("station.confirmed", Some(station), None, data.clone());
            m.log("confirm", Some(station), None, data);
            m.judge_later(station);
            t.settle().await?;
            Ok(json!({"run": run, "station": t.get(run).stations[station].status}))
        })
    }

    /// Pass a station whose conditions are not met. A reason is required; the conditions
    /// not met at the time are recorded with it.
    pub async fn force(
        &self,
        run: &str,
        station: &str,
        reason: &str,
        by: Actor,
    ) -> Result<Outcome> {
        transact!(self, by.clone(), |t| {
            if reason.trim().is_empty() {
                return invalid("forcing a station needs a reason");
            }
            t.load(run).await?;
            let rec = t.get(run);
            let (_, st) = open_station(rec, station)?;
            if !st.status.is_open() {
                return invalid(format!("station {station} is {:?}", st.status));
            }
            // A governed flow's conditions are the point of it: no one passes them by.
            if rec.governed {
                return invalid(format!(
                    "run {run} is of the governed flow {}: a station of it cannot be forced, only met",
                    rec.flow
                ));
            }
            self.authorize(
                &Op::Force {
                    station: station.into(),
                },
                &by,
                Some(rec),
            )?;
            let view = view(rec.clone());
            let unmet = view.unmet.get(station).cloned().unwrap_or_default();
            let now = t.fx.now;
            let mut m = t.m(run);
            let ids: Vec<String> = m.rec.stations[station]
                .tasks
                .iter()
                .map(|x| x.id.clone())
                .collect();
            for id in ids {
                m.cancel_task(station, &id);
            }
            if let Some(s) = m.rec.stations.get_mut(station) {
                s.forced = Some(ForcedRec {
                    by: by.clone(),
                    at: now,
                    reason: reason.to_string(),
                    unmet: unmet.clone(),
                });
            }
            let data = json!({"reason": reason, "unmet": unmet});
            m.emit("station.forced", Some(station), None, data.clone());
            m.log("force", Some(station), None, data);
            m.pass(station);
            m.advance_later();
            t.settle().await?;
            Ok(json!({"run": run}))
        })
    }

    /// Rework to `to`: it starts a new round (only the named `tasks`, if given) and every
    /// station downstream of it goes stale. `to` must be open, or listed in the `rework_to`
    /// (or `on_unmet.rework_to`) of an open station.
    pub async fn rework(
        &self,
        run: &str,
        to: &str,
        tasks: Option<Vec<String>>,
        reason: &str,
        by: Actor,
    ) -> Result<Outcome> {
        transact!(self, by.clone(), |t| {
            t.load(run).await?;
            let rec = t.get(run);
            if !rec.is_active() {
                return invalid(format!("run {run} is not active"));
            }
            let def = &rec.def;
            let target = rec
                .stations
                .get(to)
                .filter(|_| def.station(to).is_some())
                .ok_or_else(|| FlowError::NotFound(format!("station {to}")))?;
            if !target.status.is_open() {
                let listed = rec
                    .open_stations()
                    .iter()
                    .any(|o| def.station(o).is_some_and(|s| s.rework_points().iter().any(|r| r == to)));
                if !listed {
                    return invalid(format!("no open station may rework to {to}"));
                }
            }
            if let Some(names) = &tasks {
                if names.is_empty() {
                    return invalid("a partial rework names at least one task");
                }
                if let Some(n) = names.iter().find(|n| target.task(n).is_none()) {
                    return Err(FlowError::NotFound(format!("task {to}/{n}")));
                }
            }
            self.authorize(
                &Op::Rework {
                    to: to.into(),
                    tasks: tasks.clone(),
                },
                &by,
                Some(rec),
            )?;
            let mut m = t.m(run);
            m.can_rework(to).map_err(FlowError::Invalid)?;
            m.rework(to, tasks.as_deref(), reason);
            m.advance_later();
            t.settle().await?;
            Ok(json!({"run": run}))
        })
    }

    /// Release a held station: its tasks are dispatched.
    pub async fn release(&self, run: &str, station: &str, by: Actor) -> Result<Outcome> {
        transact!(self, by.clone(), |t| {
            t.load(run).await?;
            let rec = t.get(run);
            let (_, st) = open_station(rec, station)?;
            if st.status != StationStatus::Held {
                return invalid(format!("station {station} is not held"));
            }
            self.authorize(
                &Op::Release {
                    station: station.into(),
                },
                &by,
                Some(rec),
            )?;
            let mut m = t.m(run);
            let empty = {
                let s = m.rec.stations.get_mut(station).expect("checked");
                s.status = StationStatus::Working;
                s.tasks.is_empty()
            };
            m.emit("station.released", Some(station), None, Value::Null);
            m.log("release", Some(station), None, Value::Null);
            if empty {
                m.judge_later(station);
            }
            m.dispatch(station);
            m.advance_later();
            t.settle().await?;
            Ok(json!({"run": run}))
        })
    }

    /// A gate's result for one round. A result for a round that has moved on, or for a
    /// gate nobody is waiting for, is ignored (`value.applied` = false).
    pub async fn gate_result(
        &self,
        run: &str,
        station: &str,
        round: u32,
        gate: &str,
        result: GateResult,
    ) -> Result<Outcome> {
        transact!(self, Actor::flow("gate"), |t| {
            t.load(run).await?;
            let rec = t.get(run);
            let Some(sdef) = rec.def.station(station).cloned() else {
                return Err(FlowError::NotFound(format!("station {station}")));
            };
            let open = rec.stations.get(station).is_some_and(|s| {
                s.round == round
                    && matches!(s.status, StationStatus::Working | StationStatus::Unmet)
            });
            if !rec.is_active() || !open {
                return Ok(json!({"applied": false}));
            }
            let now = t.fx.now;
            if super::confirm::implicit(gate).is_some() {
                let mut m = t.m(run);
                let applied = super::confirm::take_result(m.rec, station, round, gate, &result, now) == Some(true);
                if applied {
                    m.log("gate_result", Some(station), None, json!({"gate": gate, "round": round, "pass": result.is_pass(), "verdict": result.verdict,
                           "detail": result.summary, "findings": result.findings, "evidence": result.evidence}));
                    m.judge_later(station);
                    t.settle().await?;
                }
                return Ok(json!({"applied": applied}));
            }
            let fail_on = rec.parts.gates.get(gate).and_then(|g| g.fail_on);
            // The transaction may run again on a conflict: the result is taken afresh each time.
            let result = result.clone().strict(fail_on);
            let mut m = t.m(run);
            let mut applied = false;
            if let Some(s) = m.rec.stations.get_mut(station) {
                for c in s.checks.iter_mut() {
                    let is_gate = c
                        .cond
                        .and_then(|i| sdef.exit.get(i))
                        .is_some_and(|e| matches!(e, ExitCond::Gate { gate: g, .. } if g == gate));
                    if is_gate && c.round == round && c.status == CheckStatus::Wait && !c.held_by_when() {
                        c.status = result.verdict.status();
                        c.detail = result.summary.clone();
                        c.findings = result.findings.clone();
                        c.evidence = result.evidence.clone();
                        c.metrics = result.metrics.clone();
                        c.facts = result.facts.clone();
                        c.at = now;
                        applied = true;
                    }
                }
            }
            if applied {
                // The whole result goes into the log: what was found and what it rests on, for
                // whoever checks the run afterwards.
                let mut logged = json!({"gate": gate, "round": round, "pass": result.is_pass(), "verdict": result.verdict,
                       "detail": result.summary, "findings": result.findings, "evidence": result.evidence,
                       "metrics": result.metrics});
                // Only when there are some: the histories of gates that give none read as before.
                if !result.facts.is_empty() {
                    logged["facts"] = json!(result.facts);
                }
                m.log("gate_result", Some(station), None, logged);
                m.judge_later(station);
                t.settle().await?;
            }
            Ok(json!({"applied": applied}))
        })
    }
}

// ── starting by a bundle, switching flows, proposals (in Conix: docs/design/flows.md) ──────────

impl Engine {
    /// Where a start of `name` (a flow, or a bundle with no flow of its own name) with `inputs`
    /// goes, in the packs a run in `project_root` sees ([`super::route::route`]): what a host asks
    /// before starting, to tell a person or a model which flow it will be, or that the inputs
    /// need judging.
    pub fn route(&self, name: &str, inputs: &Value, project_root: Option<&str>) -> Result<super::route::Route> {
        super::route::route(self.packs_for(project_root).as_ref(), name, inputs)
    }

    /// A start with a bundle's name made the flow it routes to, and how that was chosen in
    /// `routed`: what [`Engine::create`] does first, for a host that does something with the flow
    /// before it (makes its worktree). A start that needs triage is refused, saying so.
    pub fn resolve_start(&self, input: CreateIn) -> Result<CreateIn> {
        let root = project_root_of(&input)?;
        super::route::resolve(self.packs_for(root.as_deref()).as_ref(), input)
    }

    /// Switch a run to another flow of its bundle (`to`: its full name, or its file's stem): only
    /// while the first station is the one open and has not passed, and only to a flow where that
    /// station is a start too. The new flow and its parts are pinned as a start pins them, the
    /// inputs are the run's that it knows with `inputs` over them, the open station's tasks are
    /// cancelled and it is entered again — a new round — under the new flow. What the run wrote in
    /// its directory stays. `value`: `{run, from, to}`.
    pub async fn switch(&self, run: &str, to: &str, reason: &str, inputs: Option<Value>, by: Actor) -> Result<Outcome> {
        if reason.trim().is_empty() {
            return invalid("switching a run's flow needs a reason");
        }
        transact!(self, by.clone(), |t| {
            t.load(run).await?;
            let rec = t.get(run);
            let Some(bundle) = rec.def.bundle.clone() else {
                return invalid(format!("run {run} is of flow {}, which is in no bundle: there is no other flow to switch to", rec.flow));
            };
            let first = super::route::switch_point(rec).map_err(FlowError::Invalid)?;
            let to = super::route::switch_target(&bundle, to);
            if to == rec.flow {
                return invalid(format!("run {run} is a run of {to} already"));
            }
            let packs = self.packs_for(rec.project_root.as_deref());
            let (def, digest) = packs.flow(&to).ok_or_else(|| FlowError::NotFound(format!("flow {to}")))?;
            if def.bundle.as_deref() != Some(bundle.as_str()) {
                return invalid(format!("{to} is not a flow of bundle {bundle}: a run switches only within its bundle"));
            }
            check_def(&def, packs.as_ref())?;
            if def.station(&first).is_none() || !def.needs_of(&first).is_empty() {
                return invalid(format!("{to} does not start at station {first}, where run {run} is: it cannot take the run over"));
            }
            let new_inputs = super::route::switch_inputs(&def, &rec.inputs, inputs.as_ref())
                .map_err(|e| FlowError::Invalid(format!("the inputs for {to}: {e}")))?;
            // The same bundle, the same run: the settings it started under, not the file as it is now.
            let settings = pinned_settings(&def, packs.as_ref(), rec.parts.settings.clone())?;
            let from = rec.flow.clone();
            self.authorize(&Op::Switch { from: from.clone(), to: to.clone() }, &by, Some(rec))?;
            // The open station's work is cancelled under the definition it was dispatched by.
            {
                let mut m = t.m(run);
                let ids: Vec<String> = m.rec.stations[&first].tasks.iter().filter(|x| x.in_flight()).map(|x| x.id.clone()).collect();
                for id in ids {
                    m.cancel_task(&first, &id);
                }
            }
            let now = t.fx.now;
            {
                let mut parts = super::parts::pin(&def, packs.as_ref());
                parts.settings = settings;
                let rec = t.get_mut(run);
                let kept = rec.stations.remove(&first).unwrap_or_default();
                rec.stations = def.stations.iter().map(|s| (s.id.clone(), super::run::StationRec::new())).collect();
                rec.stations.insert(first.clone(), kept);
                rec.flow = to.clone();
                rec.def_digest = digest.clone();
                rec.parts = parts;
                rec.inputs = new_inputs.clone();
                rec.governed = packs.governed(&to);
                rec.def = def.clone();
                rec.switched.push(super::run::SwitchRec { from: from.clone(), to: to.clone(), by: by.clone(), at: now, reason: reason.to_string() });
            }
            let mut m = t.m(run);
            let data = json!({"from": from, "to": to, "reason": reason, "station": first, "inputs": new_inputs});
            m.emit("run.switched", None, None, data.clone());
            m.log("switch", Some(&first), None, data);
            m.proposals_dismissed(&first);
            m.enter(&first, None);
            if let Some(s) = m.rec.stations.get_mut(&first) {
                // What the session doing it again is told first.
                s.reworked = Some(super::run::ReworkRec {
                    by: by.clone(),
                    at: now,
                    reason: format!("the run switched from flow {from} to {to}: {reason}"),
                    from: None,
                    unmet: vec![],
                });
            }
            m.advance_later();
            t.settle().await?;
            Ok(json!({"run": run, "from": from, "to": to}))
        })
    }

    /// For developing a bundle only, never offered to a person or a model: pin `run` afresh to its
    /// flow as the packs hold it now — definition, gates, scripts, skills — keeping the settings it
    /// started under, what it wrote and every station's record. A host calls it when it is told to
    /// (Conix: `CONIX_DEV_REPIN=1` at the instance's start), so a long run resumed from a snapshot
    /// goes on under the edited bundle instead of starting over. A station that has been entered must
    /// still be in the flow — its record would refer to nothing — else it is refused; stations new
    /// to the flow are added as not entered. An unchanged definition is left alone. `value`:
    /// `{run, from, to}` (the digests), or `{run, unchanged: true}`.
    pub async fn repin(&self, run: &str, by: Actor) -> Result<Outcome> {
        transact!(self, by.clone(), |t| {
            t.load(run).await?;
            let rec = t.get(run);
            if !rec.is_active() {
                return invalid(format!("run {run} has ended: there is nothing to go on with"));
            }
            let packs = self.packs_for(rec.project_root.as_deref());
            let (def, digest) = packs.flow(&rec.flow).ok_or_else(|| FlowError::NotFound(format!("flow {}", rec.flow)))?;
            let mut parts = super::parts::pin(&def, packs.as_ref());
            parts.settings = pinned_settings(&def, packs.as_ref(), rec.parts.settings.clone())?;
            if digest == rec.def_digest && parts == rec.parts {
                return Ok(json!({"run": run, "unchanged": true}));
            }
            check_def(&def, packs.as_ref())?;
            let gone: Vec<String> = rec
                .stations
                .iter()
                .filter(|(id, s)| s.status != StationStatus::Pending && def.station(id).is_none())
                .map(|(id, _)| id.clone())
                .collect();
            if !gone.is_empty() {
                return invalid(format!("run {run} has been through {} that {} no longer has: go on from before them", gone.join(", "), rec.flow));
            }
            let from = rec.def_digest.clone();
            {
                let rec = t.get_mut(run);
                rec.stations.retain(|id, _| def.station(id).is_some());
                for s in &def.stations {
                    rec.stations.entry(s.id.clone()).or_default();
                }
                rec.def_digest = digest.clone();
                rec.parts = parts;
                rec.def = def.clone();
            }
            let mut m = t.m(run);
            let data = json!({"from": from, "to": digest});
            m.emit("run.repinned", None, None, data.clone());
            m.log("repin", None, None, data);
            m.advance_later();
            t.settle().await?;
            Ok(json!({"run": run, "from": from, "to": digest}))
        })
    }

    /// A station's session proposes, under its task's claim, that a person rework the run to
    /// `to` — one of the station's rework points ([`super::def::Station::rework_points`]) — or
    /// cancel it. Recorded on the run, open until someone reworks there (accepted), the station
    /// moves on (dismissed) or a person dismisses it. `value`: `{run, proposal}`.
    #[allow(clippy::too_many_arguments)]
    pub async fn propose(
        &self,
        run: &str,
        station: &str,
        task: &str,
        token: &str,
        kind: super::run::ProposalKind,
        to: Option<&str>,
        reason: &str,
        by: Actor,
    ) -> Result<Outcome> {
        use super::run::ProposalKind;
        if reason.trim().is_empty() {
            return invalid("a proposal needs a reason");
        }
        transact!(self, by.clone(), |t| {
            t.load(run).await?;
            let now = t.fx.now;
            let rec = t.get(run);
            let (def, st) = open_station(rec, station)?;
            held(st, station, task, token, now)?;
            let sdef = def.station(station).ok_or_else(|| FlowError::NotFound(format!("station {station}")))?;
            let to = match (kind, to.map(str::trim).filter(|s| !s.is_empty())) {
                (ProposalKind::Cancel, _) => None,
                (ProposalKind::Rework, None) => return invalid("a rework proposal names the station to go back to in `to`"),
                (ProposalKind::Rework, Some(to)) => {
                    let points = sdef.rework_points();
                    if !points.iter().any(|p| p == to) {
                        return invalid(if points.is_empty() {
                            format!("station {station} names no station to go back to: propose cancelling, or say in your output what is wrong")
                        } else {
                            format!("station {station} may go back to {} only, not {to}", points.join(", "))
                        });
                    }
                    Some(to.to_string())
                }
            };
            self.authorize(&Op::Propose { station: station.into(), kind: kind.as_str().into(), to: to.clone() }, &by, Some(rec))?;
            let round = st.round;
            let mut m = t.m(run);
            let p = super::run::ProposalRec {
                id: format!("p{}", m.rec.proposals.len() + 1),
                station: station.to_string(),
                round,
                task: task.to_string(),
                kind,
                to,
                reason: reason.trim().to_string(),
                by: by.clone(),
                at: now,
                status: super::run::ProposalStatus::Open,
                decided_by: None,
                decided_at: None,
            };
            m.rec.proposals.push(p.clone());
            let data = serde_json::to_value(&p).unwrap_or(Value::Null);
            m.emit("proposal.opened", Some(station), Some(task), data.clone());
            m.log("propose", Some(station), Some(task), data.clone());
            Ok(json!({"run": run, "proposal": data}))
        })
    }

    /// Dismiss an open proposal: nobody is going to do it. `value`: `{run, proposal}`.
    pub async fn dismiss_proposal(&self, run: &str, id: &str, by: Actor) -> Result<Outcome> {
        transact!(self, by.clone(), |t| {
            t.load(run).await?;
            let rec = t.get(run);
            let p = rec.proposals.iter().find(|p| p.id == id).ok_or_else(|| FlowError::NotFound(format!("proposal {id} of run {run}")))?;
            if !p.is_open() {
                return invalid(format!("proposal {id} is {:?} already", p.status));
            }
            self.authorize(&Op::DismissProposal { id: id.into() }, &by, Some(rec))?;
            let station = p.station.clone();
            let now = t.fx.now;
            let mut m = t.m(run);
            if let Some(p) = m.rec.proposals.iter_mut().find(|p| p.id == id) {
                p.status = super::run::ProposalStatus::Dismissed;
                p.decided_by = Some(by.clone());
                p.decided_at = Some(now);
            }
            let data = json!({"id": id, "by": by});
            m.emit("proposal.dismissed", Some(&station), None, data.clone());
            m.log("dismiss_proposal", Some(&station), None, data);
            Ok(json!({"run": run, "proposal": id}))
        })
    }
}

/// A definition that fails validation cannot start a run.
/// The flows of `packs` that use a part and are not valid.
fn broken_by(packs: &dyn Packs, kind: PartKind, name: &str) -> Vec<Value> {
    packs
        .flows()
        .into_iter()
        .filter_map(|f| packs.flow(&f))
        .filter(|(def, _)| super::parts::uses(def, kind, name))
        .filter_map(|(def, _)| {
            let problems = super::validate::validate(&def, packs);
            (!problems.is_empty()).then(|| {
                json!({"flow": def.name, "problems": problems.iter().map(ToString::to_string).collect::<Vec<_>>()})
            })
        })
        .collect()
}

fn check_def(def: &FlowDef, packs: &dyn Packs) -> Result<()> {
    let problems = validate(def, packs);
    if problems.is_empty() {
        return Ok(());
    }
    invalid(format!(
        "flow {} is not valid: {}",
        def.name,
        problems
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("; ")
    ))
}

/// The settings a run of `def` pins: those `given` (read by the host from the project), else the
/// bundle's defaults; none when its bundle declares none. Checked against what its `confirm` exits
/// read of them here, when the run starts: a rule that does not read is a definition problem then,
/// not a default it quietly falls to later.
pub(crate) fn pinned_settings(def: &FlowDef, packs: &dyn Packs, given: Option<Value>) -> Result<Option<Value>> {
    let defaults = def.bundle.as_deref().and_then(|b| crate::bundle::default_settings(packs, b));
    let settings = defaults.map(|d| given.unwrap_or(d));
    let problems = super::confirm::settings_problems(def, settings.as_ref());
    if problems.is_empty() {
        return Ok(settings);
    }
    invalid(format!("flow {} does not read in its bundle's settings: {}", def.name, problems.join("; ")))
}

/// The run is active and the station exists.
fn open_station<'r>(
    rec: &'r RunRecord,
    station: &str,
) -> Result<(&'r FlowDef, &'r super::run::StationRec)> {
    if !rec.is_active() {
        return invalid(format!("run {} is not active", rec.id));
    }
    match (rec.def.station(station), rec.stations.get(station)) {
        (Some(_), Some(s)) => Ok((&rec.def, s)),
        _ => Err(FlowError::NotFound(format!("station {station}"))),
    }
}

/// The executor of one task of a station.
fn task_executor(def: &FlowDef, station: &str, task: &str) -> Result<super::def::Executor> {
    def.station(station)
        .and_then(|s| s.task_spec(task))
        .map(|s| s.executor)
        .ok_or_else(|| FlowError::NotFound(format!("task {station}/{task}")))
}

/// Who may hand in, fail or renew a task. An external task: whoever claimed it (the token
/// says so). A session task: the kernel's dispatcher or the session itself
/// ([`Actor::agent`]); a program or subflow task: the dispatcher alone. Nobody else may,
/// even holding the token.
fn hand_in_by(
    executor: &super::def::Executor,
    by: &Actor,
    station: &str,
    task: &str,
) -> Result<()> {
    use super::def::Executor as E;
    use super::run::{AGENT_KIND, FLOW_KIND};
    let ok = match executor {
        E::External { .. } => true,
        E::Session { .. } | E::Agent { .. } => by.kind == FLOW_KIND || by.kind == AGENT_KIND,
        E::Program { .. } | E::Command { .. } | E::Subflow { .. } => by.kind == FLOW_KIND,
    };
    if ok {
        Ok(())
    } else {
        Err(FlowError::Denied(format!(
            "{station}/{task} is a {} task: the flow hands it in, not {by}",
            executor.kind()
        )))
    }
}

/// The task's current claim is `token` and has not run out: claimed, or submitted under it
/// (a submission may be made again while the claim lasts).
fn held<'r>(
    st: &'r super::run::StationRec,
    station: &str,
    task: &str,
    token: &str,
    now: u64,
) -> Result<&'r super::run::TaskRec> {
    let tr = st
        .task(task)
        .ok_or_else(|| FlowError::NotFound(format!("task {station}/{task}")))?;
    let Some(lease) = tr
        .lease
        .as_ref()
        .filter(|_| matches!(tr.status, TaskStatus::Claimed | TaskStatus::Submitted))
    else {
        return Err(FlowError::Lease(format!(
            "task {station}/{task} is {:?}, not claimed",
            tr.status
        )));
    };
    if lease.token != token {
        return Err(FlowError::Lease(format!(
            "token is not the current one for {station}/{task}"
        )));
    }
    if lease.until <= now {
        return Err(FlowError::Lease(format!(
            "the lease on {station}/{task} has expired"
        )));
    }
    Ok(tr)
}

/// The task is claimed under `token` and its lease has not run out.
fn claimed<'r>(
    st: &'r super::run::StationRec,
    station: &str,
    task: &str,
    token: &str,
    now: u64,
) -> Result<&'r super::run::TaskRec> {
    let tr = st
        .task(task)
        .ok_or_else(|| FlowError::NotFound(format!("task {station}/{task}")))?;
    let Some(lease) = tr
        .lease
        .as_ref()
        .filter(|_| tr.status == TaskStatus::Claimed)
    else {
        return Err(FlowError::Lease(format!(
            "task {station}/{task} is not claimed"
        )));
    };
    if lease.token != token {
        return Err(FlowError::Lease(format!(
            "token is not the current one for {station}/{task}"
        )));
    }
    if lease.until <= now {
        return Err(FlowError::Lease(format!(
            "the lease on {station}/{task} has expired"
        )));
    }
    Ok(tr)
}

/// The record plus what each open station is still missing, lease tokens removed.
pub fn view(mut record: RunRecord) -> RunView {
    for s in record.stations.values_mut() {
        for t in &mut s.tasks {
            if let Some(l) = t.lease.as_mut() {
                l.token.clear();
            }
        }
    }
    let mut unmet = std::collections::BTreeMap::new();
    for (id, s) in &record.stations {
        if !s.status.is_open() {
            continue;
        }
        let mut list: Vec<CheckRec> = s
            .checks
            .iter()
            .filter(|c| c.status != CheckStatus::Pass)
            .cloned()
            .collect();
        if s.status == StationStatus::Held {
            list.push(CheckRec {
                cond: None,
                kind: "hold".into(),
                label: "held".into(),
                round: s.round,
                status: CheckStatus::Wait,
                detail: "waiting for a release".into(),
                at: s.entered_at.unwrap_or(0),
                ..Default::default()
});
        } else if !s.tasks_settled() {
            let done = s
                .tasks
                .iter()
                .filter(|t| t.status == TaskStatus::Submitted)
                .count();
            list.push(CheckRec {
                cond: None,
                kind: "tasks".into(),
                label: "tasks".into(),
                round: s.round,
                status: CheckStatus::Wait,
                detail: format!("{done} of {} tasks submitted", s.tasks.len()),
                at: s.entered_at.unwrap_or(0),
                ..Default::default()
            });
        }
        unmet.insert(id.clone(), list);
    }
    let phase = Some(record.phase());
    let votes = super::confirm::votes(&record);
    let proposals = record.proposals.iter().filter(|p| p.is_open()).cloned().collect();
    RunView {
        record,
        unmet,
        phase,
        votes,
        proposals,
    }
}

/// What a run's id is made from: its flow's name, a bundle's `<bundle>/<flow>` as `<bundle>.<flow>`
/// (an id names files and directories; Conix: docs/design/layout.md §2).
pub fn id_base(flow: &str) -> String {
    flow.replace('/', ".")
}
