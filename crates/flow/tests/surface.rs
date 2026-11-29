//! The library's public surface, written down: what a host implements (the traits in
//! `kernel::host` and the runner's `SessionHost`), the types those traits hand it and take from it
//! (the runner's `OpenSpec`, `Frame` and the rest among them), the names `lib.rs` re-exports, how
//! the stores and packs are built, what the runner offers, the authoring tools' host and offer, and
//! a bundle's doctor. A change that removes or alters an
//! entry breaks the hosts that use it, and `FLOW_API_VERSION` goes up with it; an addition goes on
//! the list, with a line in the version section of `docs/embed.en.md` and `docs/embed.zh-CN.md`.
//!
//! The source is read as text and parsed (`syn`), so the check holds wherever the directory is
//! copied to. `FLOW_SURFACE=print cargo test -p harnix-flow --test surface` prints what is found,
//! in the form of the tables below.

use std::path::{Path, PathBuf};

use quote::ToTokens;

/// The host traits: each trait's header (`#[async_trait]` included when it is one), then each
/// method's signature, `= default` when it has a body a host may leave alone.
const TRAITS: &[(&str, &str)] = &[
    ("RunStore", "#[async_trait]pubtraitRunStore:Send+Sync"),
    ("RunStore::alloc_id", "asyncfnalloc_id(&self,flow:&str)->Result<String,StoreError>"),
    ("RunStore::load", "asyncfnload(&self,run:&str)->Result<Option<RunRecord>,StoreError>"),
    ("RunStore::list", "asyncfnlist(&self,q:&RunQuery)->Result<Vec<RunSummary>,StoreError>"),
    ("RunStore::commit", "asyncfncommit(&self,cs:&ChangeSet)->Result<(),StoreError>"),
    ("RunStore::history", "asyncfnhistory(&self,run:&str)->Result<Vec<History>,StoreError>"),
    ("Packs", "pubtraitPacks:Send+Sync"),
    ("Packs::flows", "fnflows(&self)->Vec<String>"),
    ("Packs::flow", "fnflow(&self,name:&str)->Option<(FlowDef,String)>"),
    ("Packs::catalog", "fncatalog(&self)->Catalog"),
    ("Packs::flow_text", "fnflow_text(&self,_name:&str)->Option<String> = default"),
    ("Packs::bundle_file", "fnbundle_file(&self,_bundle:&str,_rel:&str)->Option<String> = default"),
    ("Packs::part", "fnpart(&self,kind:PartKind,name:&str)->Option<(String,String)>"),
    ("Packs::parts", "fnparts(&self,_kind:PartKind)->Vec<String> = default"),
    ("Packs::skill", "fnskill(&self,name:&str)->Option<(String,String)> = default"),
    ("Packs::rule", "fnrule(&self,name:&str)->Option<(String,String)> = default"),
    ("Packs::policy", "fnpolicy(&self,name:&str)->Option<PolicyDef> = default"),
    ("Packs::gate", "fngate(&self,name:&str)->Option<GateDef> = default"),
    ("Packs::hook", "fnhook(&self,name:&str)->Option<HookDef> = default"),
    ("Packs::hooks", "fnhooks(&self)->Vec<HookDef> = default"),
    ("Packs::writable", "fnwritable(&self)->bool = default"),
    ("Packs::origin", "fnorigin(&self,_flow:&str)->Origin = default"),
    ("Packs::part_origin", "fnpart_origin(&self,_kind:PartKind,_name:&str)->Origin = default"),
    ("Packs::source", "fnsource(&self,_flow:&str)->Option<String> = default"),
    ("Packs::part_source", "fnpart_source(&self,_kind:PartKind,_name:&str)->Option<String> = default"),
    ("Packs::save_flow", "fnsave_flow(&self,_yaml:&str)->Result<String,String> = default"),
    ("Packs::delete_flow", "fndelete_flow(&self,_name:&str)->Result<(),String> = default"),
    ("Packs::save_part", "fnsave_part(&self,_kind:PartKind,_name:&str,_text:&str)->Result<String,String> = default"),
    ("Packs::delete_part", "fndelete_part(&self,_kind:PartKind,_name:&str)->Result<(),String> = default"),
    ("Packs::project", "fnproject(&self,_root:&str)->Option<std::sync::Arc<dynPacks>> = default"),
    ("Packs::withheld_flows", "fnwithheld_flows(&self)->Vec<(String,Withheld)> = default"),
    ("Packs::governed", "fngoverned(&self,_flow:&str)->bool = default"),
    ("Packs::governed_part", "fngoverned_part(&self,_kind:PartKind,_name:&str)->bool = default"),
    ("Authorizer", "pubtraitAuthorizer:Send+Sync"),
    ("Authorizer::check", "fncheck(&self,op:&Op,by:&Actor,run:Option<&RunRecord>)->Result<(),String>"),
    ("Tools", "#[async_trait]pubtraitTools:Send+Sync"),
    ("Tools::call", "asyncfncall(&self,tool:&str,args:&Value)->Result<Value,String>"),
    ("Approvals", "#[async_trait]pubtraitApprovals:Send+Sync"),
    ("Approvals::call", "asyncfncall(&self,run:&RunRecord,server:&str,tool:&str,arguments:&Value)->Result<Value,String>"),
    ("Gates", "#[async_trait]pubtraitGates:Send+Sync"),
    ("Gates::run", "asyncfnrun(&self,run:&RunRecord,station:&str,gate:&str)->GateResult"),
    ("Gates::run_for_task", "asyncfnrun_for_task(&self,run:&RunRecord,station:&str,_task:&str,_item:Option<&Value>,gate:&str)->GateResult = default"),
    ("Programs", "#[async_trait]pubtraitPrograms:Send+Sync"),
    ("Programs::run", "asyncfnrun(&self,step:&str,run:&RunRecord,item:Option<&Value>)->Result<Value,String>"),
    ("Exec", "#[async_trait]pubtraitExec:Send+Sync"),
    ("Exec::run", "asyncfnrun(&self,req:ExecRequest)->Result<ExecOutcome,ExecError>"),
    ("Clock", "pubtraitClock:Send+Sync"),
    ("Clock::now_ms", "fnnow_ms(&self)->u64"),
];

/// What the traits hand a host and take from it: each struct's public fields and each enum's
/// variants, by shape.
const TYPES: &[(&str, &str)] = &[
    ("StoreError::Conflict", "(String)"),
    ("StoreError::Other", "(String)"),
    ("ChangeSet.records", "Vec<(RunRecord,Option<u64>)>"),
    ("ChangeSet.history", "Vec<History>"),
    ("Event.kind", "String"),
    ("Event.run", "String"),
    ("Event.at", "u64"),
    ("Event.station", "Option<String>"),
    ("Event.task", "Option<String>"),
    ("Event.data", "Value"),
    (
        "WorkItem::Task",
        "{run:String,station:String,round:u32,task:String,token:String,attempt:u32,executor:Executor,\
         skill:Option<String>,skill_digest:Option<String>,rules:Vec<(String,Option<String>)>,\
         permissions:Vec<Granted>,writes:Option<super::parts::WriteScope>,item:Option<Value>,output_schema:Option<Value>,protocol:Option<String>,\
         session_key:Option<String>,session:Option<String>,placement:Option<Placement>,\
         delivery:Option<Delivery>,scene:Option<String>}",
    ),
    ("WorkItem::Gate", "{run:String,station:String,round:u32,gate:String}"),
    ("WorkItem::Approval", "{run:String,station:String,round:u32,cond:usize}"),
    ("WorkItem::CloseSession", "{session:String}"),
    ("WorkItem::TaskGate", "{run:String,station:String,round:u32,task:String,seq:u32,cond:usize,gate:String}"),
    ("WorkItem::Items", "{run:String,station:String,round:u32,script:String}"),
    ("WorkItem::Fork", "{run:String,station:String,round:u32,task:String,token:String}"),
    ("WorkItem::Join", "{run:String,station:String,task:String,child:String}"),
    ("Outcome.value", "Value"),
    ("Outcome.events", "Vec<Event>"),
    ("Outcome.work", "Vec<WorkItem>"),
    ("Outcome.bookkeeping", "bool"),
    ("Op", "#[non_exhaustive]"),
    ("Op::Create", "{flow:String,subject:String}"),
    ("Op::Claim", "{station:String,task:String,who:Option<String>}"),
    ("Op::Submit", "{station:String,task:String,executor:String,who:Option<String>}"),
    ("Op::Fail", "{station:String,task:String,executor:String}"),
    ("Op::Heartbeat", "{station:String,task:String,executor:String}"),
    ("Op::Confirm", "{station:String,pass:bool,who:Option<String>}"),
    ("Op::Force", "{station:String}"),
    ("Op::Rework", "{to:String,tasks:Option<Vec<String>>}"),
    ("Op::Release", "{station:String}"),
    ("Op::Retry", "{station:String,task:String}"),
    ("Op::RerunGates", "{station:String}"),
    ("Op::Cancel", ""),
    ("Op::Pause", ""),
    ("Op::Resume", ""),
    ("Op::AttachSession", "{station:String,task:String,session:String}"),
    ("Op::EditFlow", "{flow:String}"),
    ("Op::EditPart", "{kind:PartKind,name:String}"),
    ("Op::Worktree", "{action:String}"),
    ("Op::ReadFlows", ""),
    ("Op::ReadFlow", "{flow:String}"),
    ("Op::ListRuns", "{flow:Option<String>}"),
    ("Op::ReadRun", ""),
    ("Op::DryRun", "{flow:String}"),
    ("Op::Switch", "{from:String,to:String}"),
    ("Op::Propose", "{station:String,kind:String,to:Option<String>}"),
    ("Op::DismissProposal", "{id:String}"),
    ("Origin", "#[non_exhaustive]"),
    ("Origin::Builtin", ""),
    ("Origin::Override", ""),
    ("Origin::User", ""),
    ("Origin::Project", ""),
    ("Origin::Plugin", ""),
    ("Withheld", "#[non_exhaustive]"),
    ("Withheld::Untrusted", ""),
    ("Withheld::Unreadable", ""),
    ("Withheld::Shadowed", ""),
    ("Withheld::Governed", ""),
];

/// What `lib.rs` offers at the root: each re-exported name with the module it comes from, the
/// public modules, and the constants it defines itself.
const EXPORTS: &[(&str, &str)] = &[
    ("FLOW_API_VERSION", "const:u32"),
    ("DEFINITION_FORMAT", "const:u32"),
    ("RUN_FORMAT", "const:u32"),
    ("archive", "mod"),
    ("author", "mod"),
    ("bundle", "mod"),
    ("conformance", "mod"),
    ("dryrun", "mod"),
    ("kernel", "mod"),
    ("packs", "mod"),
    ("runner", "mod"),
    ("store", "mod"),
    ("wire", "mod"),
    ("Mocks", "dryrun"),
    ("Sandbox", "dryrun"),
    ("definition_schema", "kernel::def"),
    ("Assert", "kernel::def"),
    ("ConfirmVia", "kernel::def"),
    ("Binds", "kernel::def"),
    ("BindsWord", "kernel::def"),
    ("BINDS_DELIVERABLES", "kernel::def"),
    ("RejectRule", "kernel::def"),
    ("FlowResult", "kernel::def"),
    ("Foreach", "kernel::def"),
    ("ForeachScript", "kernel::def"),
    ("Require", "kernel::def"),
    ("RequireWord", "kernel::def"),
    ("DecisionMap", "kernel::def"),
    ("McpApproval", "kernel::def"),
    ("McpCall", "kernel::def"),
    ("duration_ms", "kernel::def"),
    ("Executor", "kernel::def"),
    ("ExitCond", "kernel::def"),
    ("ExitWhen", "kernel::def"),
    ("WhenAnswer", "kernel::def"),
    ("FlowDef", "kernel::def"),
    ("Guard", "kernel::def"),
    ("InputDef", "kernel::def"),
    ("MainSession", "kernel::def"),
    ("OnUnmet", "kernel::def"),
    ("OrSetting", "kernel::def"),
    ("Pace", "kernel::def"),
    ("Retry", "kernel::def"),
    ("SessionBinding", "kernel::def"),
    ("Station", "kernel::def"),
    ("TaskSpec", "kernel::def"),
    ("Work", "kernel::def"),
    ("DEFAULT_OUTPUT_DIR", "kernel::def"),
    ("DEFAULT_REWORK_LIMIT", "kernel::def"),
    ("EFFORTS", "kernel::def"),
    ("MAIN_SESSION_KEY", "kernel::def"),
    ("MAX_REWORK_LIMIT", "kernel::def"),
    ("view", "kernel::engine"),
    ("worktree_may_end", "kernel::engine"),
    ("CreateIn", "kernel::engine"),
    ("Engine", "kernel::engine"),
    ("Prepared", "kernel::engine"),
    ("DEFAULT_LEASE_MS", "kernel::engine"),
    ("DEFAULT_RETRIES", "kernel::engine"),
    ("MAX_LEASE_MS", "kernel::engine"),
    ("MAX_SUBFLOW_DEPTH", "kernel::engine"),
    ("digest", "kernel::host"),
    ("facts_problem", "kernel::host"),
    ("AllowAll", "kernel::host"),
    ("Authorizer", "kernel::host"),
    ("Catalog", "kernel::host"),
    ("ChangeSet", "kernel::host"),
    ("Clock", "kernel::host"),
    ("Delivery", "kernel::host"),
    ("Event", "kernel::host"),
    ("FixedClock", "kernel::host"),
    ("GateResult", "kernel::host"),
    ("Approvals", "kernel::host"),
    ("Gates", "kernel::host"),
    ("ManualClock", "kernel::host"),
    ("NoTools", "kernel::host"),
    ("Op", "kernel::host"),
    ("Origin", "kernel::host"),
    ("Outcome", "kernel::host"),
    ("Packs", "kernel::host"),
    ("Placement", "kernel::host"),
    ("Programs", "kernel::host"),
    ("Enforcement", "kernel::host"),
    ("Exec", "kernel::host"),
    ("ExecError", "kernel::host"),
    ("ExecOutcome", "kernel::host"),
    ("ExecProfile", "kernel::host"),
    ("ExecRequest", "kernel::host"),
    ("OutputKeep", "kernel::host"),
    ("RunStore", "kernel::host"),
    ("StoreError", "kernel::host"),
    ("SystemClock", "kernel::host"),
    ("Tools", "kernel::host"),
    ("Withheld", "kernel::host"),
    ("WorkItem", "kernel::host"),
    ("EVENT_KINDS", "kernel::host"),
    ("ProjectLayout", "kernel::layout"),
    ("glob", "kernel::parts"),
    ("judge", "kernel::parts"),
    ("judge_under", "kernel::parts"),
    ("part_schema", "kernel::parts"),
    ("permissions_of", "kernel::parts"),
    ("rules_of", "kernel::parts"),
    ("Call", "kernel::parts"),
    ("Effect", "kernel::parts"),
    ("GateDef", "kernel::parts"),
    ("GateKind", "kernel::parts"),
    ("Granted", "kernel::parts"),
    ("HookDef", "kernel::parts"),
    ("HookKind", "kernel::parts"),
    ("PartKind", "kernel::parts"),
    ("Permission", "kernel::parts"),
    ("Pinned", "kernel::parts"),
    ("PolicyDef", "kernel::parts"),
    ("Verdict", "kernel::parts"),
    ("narrow_writes", "kernel::parts"),
    ("resolve_writes", "kernel::parts"),
    ("WriteScope", "kernel::parts"),
    ("WRITE_TOOLS", "kernel::parts"),
    ("agent_tag", "kernel::protocol"),
    ("ask_rules", "kernel::protocol"),
    ("skill_body", "kernel::protocol"),
    ("STRUCTURED_OUTPUT_TOOL", "kernel::protocol"),
    ("run_schema", "kernel::run"),
    ("Actor", "kernel::run"),
    ("ArchiveRef", "kernel::run"),
    ("BoundSession", "kernel::run"),
    ("CheckRec", "kernel::run"),
    ("Evidence", "kernel::run"),
    ("Finding", "kernel::run"),
    ("GateVerdict", "kernel::run"),
    ("ReworkRec", "kernel::run"),
    ("Severity", "kernel::run"),
    ("CheckStatus", "kernel::run"),
    ("ConfirmRec", "kernel::run"),
    ("ForcedRec", "kernel::run"),
    ("ForkPoint", "kernel::run"),
    ("ForkRec", "kernel::run"),
    ("History", "kernel::run"),
    ("Lease", "kernel::run"),
    ("ParentRef", "kernel::run"),
    ("AskRec", "kernel::run"),
    ("ApprovalRec", "kernel::run"),
    ("AgentDelivery", "kernel::run"),
    ("DeliveryRec", "kernel::run"),
    ("PauseRec", "kernel::run"),
    ("Phase", "kernel::run"),
    ("RunQuery", "kernel::run"),
    ("RunRecord", "kernel::run"),
    ("RunStatus", "kernel::run"),
    ("RunSummary", "kernel::run"),
    ("RunView", "kernel::run"),
    ("StationRec", "kernel::run"),
    ("StationStatus", "kernel::run"),
    ("TaskExitRec", "kernel::run"),
    ("TaskRec", "kernel::run"),
    ("TaskStatus", "kernel::run"),
    ("Tokens", "kernel::run"),
    ("Trigger", "kernel::run"),
    ("Usage", "kernel::run"),
    ("Votes", "kernel::run"),
    ("NotRequiredRec", "kernel::run"),
    ("WhenRec", "kernel::run"),
    ("Workspace", "kernel::run"),
    ("WorktreeEnd", "kernel::run"),
    ("WorktreeOutcome", "kernel::run"),
    ("WorktreeRec", "kernel::run"),
    ("AGENT_KIND", "kernel::run"),
    ("DEVICE_KIND", "kernel::run"),
    ("FLOW_KIND", "kernel::run"),
    ("Route", "kernel::route"),
    ("RouteCandidate", "kernel::route"),
    ("ProposalKind", "kernel::run"),
    ("ProposalRec", "kernel::run"),
    ("ProposalStatus", "kernel::run"),
    ("RoutedBy", "kernel::run"),
    ("RoutedRec", "kernel::run"),
    ("SwitchRec", "kernel::run"),
    ("minimal", "kernel::schema"),
    ("part_problems", "kernel::validate"),
    ("validate", "kernel::validate"),
    ("validate_yaml", "kernel::validate"),
    ("Problem", "kernel::validate"),
    ("FlowError", "kernel"),
    ("Result", "kernel"),
    ("doctor", "runner"),
    ("doctor_with", "runner"),
    ("DoctorExec", "runner"),
    ("DoctorFinding", "runner"),
    ("DoctorLevel", "runner"),
    ("DoctorReport", "runner"),
    ("DOCTOR_TIMEOUT", "runner"),
    ("project_pack_dir", "packs"),
    ("DirPacks", "packs"),
    ("MemPacks", "packs"),
    ("ProjectPacks", "packs"),
    ("ProjectTrust", "packs"),
    ("Shadowing", "packs"),
    ("FileStore", "store"),
    ("Hooked", "store"),
    ("MemStore", "store"),
    ("GUIDE_EN", "const:&str"),
    ("GUIDE_ZH", "const:&str"),
    ("GUIDE_TOPICS", "const:&[&str]"),
];

/// How the stores and packs are built and what else their own impls offer: every public method of
/// their inherent impls.
const BUILDERS: &[(&str, &str)] = &[
    ("MemStore::new", "fnnew()->Self"),
    ("FileStore::new", "fnnew(dir:implInto<PathBuf>)->Self"),
    ("FileStore::dir", "fndir(&self)->&Path"),
    ("Hooked::new", "fnnew(inner:S)->Self"),
    ("Hooked::ids", "fnids(mutself,ids:implFn(&str)->String+Send+Sync+'static)->Self"),
    ("Hooked::check_commits", "fncheck_commits(mutself,check:implFn(&ChangeSet)->Result<(),StoreError>+Send+Sync+'static,)->Self"),
    ("Hooked::inner", "fninner(&self)->&S"),
    ("MemPacks::new", "fnnew()->Self"),
    ("MemPacks::examples", "fnexamples()->Self"),
    ("MemPacks::flow", "fnflow(self,yaml:&str)->Self"),
    ("MemPacks::skill", "fnskill(self,name:&str,body:&str)->Self"),
    ("MemPacks::part", "fnpart(self,kind:PartKind,name:&str,text:&str)->Self"),
    ("MemPacks::rule", "fnrule(self,name:&str,text:&str)->Self"),
    ("MemPacks::policy", "fnpolicy(self,yaml:&str)->Self"),
    ("MemPacks::gate_def", "fngate_def(self,yaml:&str)->Self"),
    ("MemPacks::hook", "fnhook(self,yaml:&str)->Self"),
    ("MemPacks::scene", "fnscene(self,name:&str)->Self"),
    ("MemPacks::step", "fnstep(self,name:&str)->Self"),
    ("MemPacks::check", "fncheck(self,name:&str)->Self"),
    ("MemPacks::tool", "fntool(self,name:&str)->Self"),
    ("MemPacks::command_gates", "fncommand_gates(self)->Self"),
    ("MemPacks::template", "fntemplate(self,name:&str)->Self"),
    ("MemPacks::instance", "fninstance(self,name:&str)->Self"),
    ("MemPacks::space", "fnspace(self,name:&str)->Self"),
    ("MemPacks::model", "fnmodel(self,name:&str)->Self"),
    ("MemPacks::submit_scene", "fnsubmit_scene(self,name:&str)->Self"),
    ("MemPacks::main_scene", "fnmain_scene(self,name:&str)->Self"),
    ("MemPacks::writable", "fnwritable(self)->Self"),
    ("MemPacks::put_flow", "fnput_flow(&self,yaml:&str)"),
    ("MemPacks::put_part", "fnput_part(&self,kind:PartKind,name:&str,text:&str)"),
    ("MemPacks::flow_text", "fnflow_text(&self,name:&str)->Option<String>"),
    ("DirPacks::new", "fnnew(dirs:implIntoIterator<Item=implInto<PathBuf>>)->Self"),
    ("DirPacks::writable", "fnwritable(dir:implInto<PathBuf>)->Self"),
    ("DirPacks::with_writable", "fnwith_writable(mutself,dir:implInto<PathBuf>)->Self"),
    ("DirPacks::with_builtin", "fnwith_builtin(mutself,packs:MemPacks)->Self"),
    ("DirPacks::with_plugin", "fnwith_plugin(mutself,name:implInto<String>,dir:implInto<PathBuf>)->Self"),
    ("DirPacks::with_governed", "fnwith_governed(mutself,plugin:implInto<String>,flows:Option<Vec<String>>)->Self"),
    ("DirPacks::with_catalog", "fnwith_catalog(mutself,catalog:Catalog)->Self"),
    ("DirPacks::shadowed", "fnshadowed(&self)->Vec<Shadowing>"),
    ("DirPacks::writable_dir", "fnwritable_dir(&self)->Option<&Path>"),
    ("DirPacks::flow_text", "fnflow_text(&self,name:&str)->Option<String>"),
    ("ProjectPacks::new", "fnnew(base:Arc<dynPacks>,root:implInto<PathBuf>,layout:&ProjectLayout,trusted:bool)->Self"),
    ("ProjectPacks::dir", "fndir(&self)->&Path"),
    ("ProjectPacks::trusted", "fntrusted(&self)->bool"),
    ("ProjectTrust::set", "fnset(&self,root:&str,trusted:bool)"),
    ("ProjectTrust::trusted", "fntrusted(&self,root:&str)->bool"),
    ("ProjectTrust::any_trusted", "fnany_trusted(&self)->bool"),
    (
        "ProjectLayout::new",
        "fnnew(dir:implInto<String>,worktrees_root:implInto<PathBuf>,branch_prefix:implInto<String>)->Self",
    ),
    ("ProjectLayout::with_agent_dirs", "fnwith_agent_dirs<I,S>(mutself,dirs:I)->SelfwhereI:IntoIterator<Item=S>,S:Into<String>,"),
    ("ProjectLayout::with_runs_dir", "fnwith_runs_dir(mutself,dir:implInto<String>)->Self"),
    ("ProjectLayout::with_artifacts_dir", "fnwith_artifacts_dir(mutself,dir:implInto<String>)->Self"),
    ("ProjectLayout::with_commit_word", "fnwith_commit_word(mutself,word:implInto<String>)->Self"),
    ("ProjectLayout::artifacts_dir", "fnartifacts_dir(&self,base:&Path)->Option<PathBuf>"),
    ("ProjectLayout::run_dir", "fnrun_dir(&self,base:&Path,run:&str)->Option<PathBuf>"),
    ("ProjectLayout::bundle_data_dir", "fnbundle_data_dir(&self,base:&Path,bundle:&str)->Option<PathBuf>"),
    ("ProjectLayout::data_dir", "fndata_dir(&self,project:&Path)->PathBuf"),
    ("ProjectLayout::pack_dir", "fnpack_dir(&self,project:&Path)->PathBuf"),
    ("ProjectLayout::runs_dir", "fnruns_dir(&self,base:&Path)->PathBuf"),
    ("ProjectLayout::worktree_dir", "fnworktree_dir(&self,run:&str)->PathBuf"),
    ("ProjectLayout::worktree_branch", "fnworktree_branch(&self,run:&str)->String"),
    ("ProjectLayout::reserved", "fnreserved(&self,root:&str)->Vec<String>"),
    ("ProjectLayout::agent_dirs_in", "fnagent_dirs_in(&self,root:&str)->Vec<String>"),
];

/// The types whose inherent impls [`BUILDERS`] lists, and the file each is in.
const BUILT: &[(&str, &str)] = &[
    ("MemStore", "src/store.rs"),
    ("FileStore", "src/store.rs"),
    ("Hooked", "src/store.rs"),
    ("MemPacks", "src/packs.rs"),
    ("DirPacks", "src/packs.rs"),
    ("ProjectPacks", "src/packs.rs"),
    ("ProjectTrust", "src/packs.rs"),
    ("ProjectLayout", "src/kernel/layout.rs"),
];

/// The runner's host trait and what crosses it (`src/runner/host.rs`): each method of
/// `SessionHost`, and each public field and variant of the types.
const SESSION_HOST: &[(&str, &str)] = &[
    ("SessionHost", "#[async_trait]pubtraitSessionHost:Send+Sync"),
    ("SessionHost::open", "asyncfnopen(&self,spec:OpenSpec)->Result<Opened,HostError>"),
    ("SessionHost::lookup", "asyncfnlookup(&self,id:&SessionId)->Result<Option<SessionInfo>,HostError>"),
    ("SessionHost::watch", "asyncfnwatch(&self,id:&SessionId)->Result<Watch,HostError>"),
    ("SessionHost::send", "asyncfnsend(&self,id:&SessionId,text:&str)->Result<(),HostError>"),
    ("SessionHost::interrupt", "asyncfninterrupt(&self,id:&SessionId)->Result<(),HostError>"),
    ("SessionHost::close", "asyncfnclose(&self,id:&SessionId)->Result<(),HostError>"),
    ("SessionHost::answer", "asyncfnanswer(&self,id:&SessionId,ask:&str,decision:Decision)->Result<(),HostError>"),
    ("SessionHost::note", "asyncfnnote(&self,id:&SessionId,note:Note)->Result<(),HostError>"),
    ("SessionHost::project_trusted", "asyncfnproject_trusted(&self,root:&Path)->Result<bool,HostError>"),
    ("SessionHost::agent_tasks", "asyncfnagent_tasks(&self,_id:&SessionId,_tag:&str)->Result<Option<Vec<AgentTask>>,HostError> = default"),
    ("SessionHost::run_over", "asyncfnrun_over(&self,_run:&str) = default"),
    ("SessionId", "type=String"),
    ("OpenSpec", "#[non_exhaustive]"),
    ("OpenSpec.key", "String"),
    ("OpenSpec.run", "String"),
    ("OpenSpec.main", "bool"),
    ("OpenSpec.profile", "String"),
    ("OpenSpec.title", "Option<String>"),
    ("OpenSpec.project_root", "Option<PathBuf>"),
    ("OpenSpec.placement", "Placement"),
    ("OpenSpec.asks", "Vec<String>"),
    ("OpenSpec.output_schema", "Option<Value>"),
    ("OpenSpec.delivery", "Delivery"),
    ("OpenSpec.shown_in", "Option<String>"),
    ("OpenSpec.recording", "Option<String>"),
    ("OpenSpec.tools", "Vec<ToolSpec>"),
    ("OpenSpec.deny_read", "Vec<PathBuf>"),
    ("ToolSpec.name", "String"),
    ("ToolSpec.description", "String"),
    ("ToolSpec.input_schema", "Value"),
    ("ToolSpec.read_only", "bool"),
    ("Opened.id", "SessionId"),
    ("Opened.existed", "bool"),
    ("SessionInfo.project_root", "Option<PathBuf>"),
    ("SessionInfo.turn_running", "bool"),
    ("Watch.frames", "Pin<Box<dynStream<Item=Frame>+Send>>"),
    ("Watch.info", "SessionInfo"),
    ("Frame", "#[non_exhaustive]"),
    ("Frame::TurnStarted", "{turn:String,text:String}"),
    ("Frame::ToolCall", "{turn:String,call:String,tool:String,input:Value,agent:Option<SessionId>}"),
    ("Frame::ToolResult", "{turn:String,call:String,agent:Option<SessionId>}"),
    ("Frame::Asked", "{turn:String,ask:String,call:Option<String>,tool:String,paths:Vec<String>,agent:Option<SessionId>}"),
    ("Frame::AgentStarted", "{turn:String,call:Option<String>,agent:SessionId,agent_type:Option<String>}"),
    ("Frame::AgentEnded", "{turn:String,agent:SessionId,ok:bool}"),
    ("Frame::TurnSettled", "{turn:String,end:TurnEnd,output:Option<Value>,usage:Option<Usage>}"),
    ("Frame::Lagged", ""),
    ("TurnEnd::Done", ""),
    ("TurnEnd::Interrupted", ""),
    ("TurnEnd::Error", "{retryable:bool,kind:String,message:String}"),
    ("Decision::Allow", ""),
    ("Decision::Deny", "{reason:String}"),
    ("Note.event", "String"),
    ("Note.payload", "Value"),
    ("HostError::Gone", "(String)"),
    ("HostError::Refused", "(String)"),
    ("HostError::Unavailable", "(String)"),
    ("HostError::Other", "(String)"),
];

/// What the runner offers a host (`src/runner/mod.rs`, `tools.rs`): the public methods of
/// `Runner`, `CatalogPacks` and `FlowTools`, and `RunnerConfig`'s and `Changed`'s fields.
const RUNNER: &[(&str, &str)] = &[
    ("Runner::new", "fnnew(engine:Arc<Engine>,host:Arc<dynSessionHost>,cfg:RunnerConfig)->Arc<Self>"),
    ("Runner::start", "asyncfnstart(self:&Arc<Self>)"),
    ("Runner::stop", "asyncfnstop(&self,grace:Duration)->bool"),
    ("Runner::apply", "asyncfnapply(self:&Arc<Self>,outcome:Outcome)"),
    ("Runner::apply_for", "asyncfnapply_for(self:&Arc<Self>,run:&str,outcome:Outcome)"),
    ("Runner::settle", "asyncfnsettle(self:&Arc<Self>,result:crate::Result<Outcome>)->crate::Result<Value>"),
    ("Runner::start_run", "asyncfnstart_run(self:&Arc<Self>,input:CreateIn,by:Actor)->crate::Result<Outcome>"),
    ("Runner::end_worktree", "asyncfnend_worktree(&self,run:&str,how:WorktreeEnd,by:Actor)->Result<Outcome,EndError>"),
    ("Runner::ensure_main", "asyncfnensure_main(self:&Arc<Self>,run:&str)->Result<SessionId,String>"),
    ("Runner::events", "fnevents(&self)->broadcast::Receiver<Event>"),
    ("Runner::changes", "fnchanges(&self)->broadcast::Receiver<Changed>"),
    ("Runner::tools", "fntools(&self)->&FlowTools"),
    ("Runner::set_trust", "fnset_trust(&self,root:&Path,trusted:bool)"),
    ("Runner::hear", "asyncfnhear(&self,root:&str)->bool"),
    ("Runner::engine", "fnengine(&self)->&Arc<Engine>"),
    ("Runner::host", "fnhost(&self)->&Arc<dynSessionHost>"),
    ("Runner::config", "fnconfig(&self)->&RunnerConfig"),
    ("Runner::trust", "fntrust(&self)->&Arc<ProjectTrust>"),
    ("Runner::exec", "fnexec(&self)->&Arc<dyncrate::kernel::host::Exec>"),
    ("Runner::hook_status", "fnhook_status(&self)->Vec<Value>"),
    ("Runner::agents_of", "fnagents_of(&self,run:&str)->Vec<Value>"),
    ("Runner::run_of_session", "asyncfnrun_of_session(&self,id:&SessionId)->Option<String>"),
    ("Runner::binding", "fnbinding(&self,id:&SessionId)->Option<Binding>"),
    ("Runner::stopping", "fnstopping(&self)->bool"),
    ("Runner::tasks_left", "fntasks_left(&self)->usize"),
    ("CatalogPacks::new", "fnnew(cfg:&RunnerConfig,templates:Vec<String>)->Self"),
    ("CatalogPacks::over", "fnover(cfg:&RunnerConfig,templates:Vec<String>,packs:Arc<dynPacks>)->Self"),
    ("CatalogPacks::set_inner", "fnset_inner(&self,packs:Arc<dynPacks>)"),
    ("CatalogPacks::set_layout", "fnset_layout(&self,layout:ProjectLayout)"),
    ("FlowTools::specs", "fnspecs(&self)->&[ToolSpec]"),
    ("FlowTools::call", "asyncfncall(&self,session:&SessionId,tool:&str,input:Value)->ToolReply"),
    ("FlowTools::call_in", "asyncfncall_in(&self,session:&SessionId,tool:&str,input:Value,project:Option<&std::path::Path>)->ToolReply"),
    ("ScriptedHost::new", "fnnew()->Arc<Self>"),
    ("ScriptedHost::station", "fnstation(&self,station:&str,turns:Vec<Turn>)->&Self"),
    ("ScriptedHost::main", "fnmain(&self,turns:Vec<Turn>)->&Self"),
    ("ScriptedHost::shared", "fnshared(&self,key:&str,turns:Vec<Turn>)->&Self"),
    ("ScriptedHost::on_send", "fnon_send(&self,f:implFnMut(&SessionId,&str)+Send+'static)->&Self"),
    ("ScriptedHost::trust", "fntrust(&self,root:&Path,trusted:bool)->&Self"),
    ("ScriptedHost::agent_task", "fnagent_task(&self,tag:&str,task:super::host::AgentTask)->&Self"),
    ("ScriptedHost::tells_agent_tasks", "fntells_agent_tasks(&self)->&Self"),
    ("ScriptedHost::refuse", "fnrefuse(&self,why:Option<&str>)->&Self"),
    ("ScriptedHost::interrupted_turns_spend", "fninterrupted_turns_spend(&self,u:crate::Usage)->&Self"),
    ("ScriptedHost::unavailable", "fnunavailable(&self,on:bool)->&Self"),
    ("ScriptedHost::opened", "fnopened(&self)->Vec<OpenSpec>"),
    ("ScriptedHost::sent", "fnsent(&self)->Vec<(SessionId,String)>"),
    ("ScriptedHost::sent_to", "fnsent_to(&self,id:&str)->Vec<String>"),
    ("ScriptedHost::answers", "fnanswers(&self)->Vec<(SessionId,String,Decision)>"),
    ("ScriptedHost::interrupts", "fninterrupts(&self)->Vec<SessionId>"),
    ("ScriptedHost::notes", "fnnotes(&self)->Vec<(SessionId,Note)>"),
    ("ScriptedHost::over", "fnover(&self)->Vec<String>"),
    ("ScriptedHost::session_of", "fnsession_of(&self,key:&str)->Option<SessionId>"),
    ("ScriptedHost::running", "fnrunning(&self,id:&str)->bool"),
    ("ScriptedHost::push", "fnpush(&self,id:&str,frame:Frame)"),
    ("RunnerConfig.profiles", "Vec<String>"),
    ("RunnerConfig.submit_profiles", "BTreeSet<String>"),
    ("RunnerConfig.main_profile", "Option<String>"),
    ("RunnerConfig.project_profiles", "BTreeSet<String>"),
    ("RunnerConfig.guarded", "Vec<String>"),
    ("RunnerConfig.command_gates", "bool"),
    ("RunnerConfig.env_deny", "Vec<String>"),
    ("RunnerConfig.lease_ms", "u64"),
    ("RunnerConfig.tick_ms", "u64"),
    ("RunnerConfig.hook_headers", "String"),
    ("RunnerConfig.recording", "Option<RecordingFn>"),
    ("RunnerConfig.main_recording", "Option<MainRecordingFn>"),
    ("RunnerConfig.programs", "Option<Arc<dynPrograms>>"),
    ("RunnerConfig.gates", "Option<Arc<dynGates>>"),
    ("RunnerConfig.approvals", "Option<Arc<dyncrate::kernel::host::Approvals>>"),
    ("RunnerConfig.hook_transport", "Option<Arc<dynHookTransport>>"),
    ("RunnerConfig.trust", "Arc<ProjectTrust>"),
    ("RunnerConfig.exec", "Option<Arc<dyncrate::kernel::host::Exec>>"),
    ("Changed.runs", "BTreeSet<String>"),
    ("Changed.substantive", "bool"),
    ("ToolReply.text", "String"),
    ("ToolReply.is_error", "bool"),
    ("ToolReply.end_turn", "bool"),
    ("Turn::Ends", "{output:Option<Value>}"),
    ("Turn::Runs", ""),
    ("Turn::Asks", "{tool:String,paths:Vec<String>,input:Value,then:Box<Turn>}"),
    ("Turn::Errors", "{retryable:bool,message:String}"),
    ("EndError::Flow", "(FlowError)"),
    ("EndError::Conflict", "{files:Vec<String>,branch:String,worktree:String}"),
    ("EndError::Git", "{message:String,branch:String}"),
    ("EndError::Lost", "(String)"),
];

/// The authoring tools (`src/author.rs`): `AuthorHost`'s methods, `Notice`, what `AuthorTools`
/// offers, and the module's public functions and constants.
const AUTHOR: &[(&str, &str)] = &[
    ("AuthorHost", "#[async_trait]pubtraitAuthorHost:Send+Sync"),
    ("AuthorHost::current", "asyncfncurrent(&self,session:&SessionId)->Option<String>"),
    ("AuthorHost::project", "asyncfnproject(&self,session:&SessionId)->Option<String>"),
    ("AuthorHost::pinned", "fnpinned(&self,_session:&SessionId)->bool = default"),
    ("AuthorHost::no_current", "fnno_current(&self,_session:&SessionId)->String = default"),
    ("AuthorHost::current_run", "asyncfncurrent_run(&self,_session:&SessionId)->Option<String> = default"),
    ("AuthorHost::set_project", "asyncfnset_project(&self,_session:&SessionId,_root:&str) = default"),
    ("AuthorHost::created", "asyncfncreated(&self,_session:&SessionId,_flow:&str)->Option<String> = default"),
    ("AuthorHost::notice", "asyncfnnotice(&self,_notice:Notice) = default"),
    ("AuthorHost::guide_notes", "fnguide_notes(&self,_topic:Option<&str>,_zh:bool)->Option<String> = default"),
    ("Notice", "#[non_exhaustive]"),
    ("Notice::Packs", ""),
    ("Notice::Deleted", "{flow:String,gone:bool}"),
    ("Notice::DryRun", "{run:String}"),
    ("TOOL_LIST", "const:&str"),
    ("TOOL_SHOW", "const:&str"),
    ("TOOL_SCHEMA", "const:&str"),
    ("TOOL_VALIDATE", "const:&str"),
    ("TOOL_CREATE", "const:&str"),
    ("TOOL_UPDATE", "const:&str"),
    ("TOOL_DELETE", "const:&str"),
    ("TOOL_PART_SET", "const:&str"),
    ("TOOL_PART_DELETE", "const:&str"),
    ("TOOL_DRY_RUN", "const:&str"),
    ("TOOL_GATE_TRY", "const:&str"),
    ("TOOL_START", "const:&str"),
    ("TOOL_GUIDE", "const:&str"),
    ("TOOL_RUNS", "const:&str"),
    ("TOOL_RUN", "const:&str"),
    ("TOOL_PAUSE", "const:&str"),
    ("TOOL_RESUME", "const:&str"),
    ("TOOL_CANCEL", "const:&str"),
    ("TOOL_CONFIRM", "const:&str"),
    ("TOOL_FORCE", "const:&str"),
    ("TOOL_REWORK", "const:&str"),
    ("TOOL_RETRY", "const:&str"),
    ("TOOL_RELEASE", "const:&str"),
    ("TOOL_SWITCH", "const:&str"),
    ("RUN_TOOLS", "const:[&str;9]"),
    ("CONVERSATION_KIND", "const:&str"),
    ("NO_CURRENT", "const:&str"),
    ("tool_specs", "fntool_specs()->Vec<ToolSpec>"),
    ("AuthorTools::new", "fnnew(runner:&Arc<Runner>,sandbox:Arc<Sandbox>,host:Arc<dynAuthorHost>)->Self"),
    ("AuthorTools::specs", "fnspecs(&self)->&[ToolSpec]"),
    ("AuthorTools::call", "asyncfncall(&self,session:&SessionId,tool:&str,input:Value,by:&Actor)->ToolReply"),
    ("project_root", "fnproject_root(root:&str)->Result<String,String>"),
    ("catalog_json", "fncatalog_json(packs:&dynPacks)->Value"),
    ("part_schemas", "fnpart_schemas()->Value"),
    ("parts_used", "fnparts_used(packs:&dynPacks,def:&FlowDef)->Value"),
];

/// A bundle's doctor (`src/runner/doctor.rs`, in Conix): the function a host calls, what it gets
/// back, the report's own methods.
const DOCTOR: &[(&str, &str)] = &[
    ("doctor", "asyncfndoctor(packs:&dynPacks,layout:Option<&ProjectLayout>,bundle:&str,project:&Path)->Result<DoctorReport,String>"),
    ("doctor_with", "asyncfndoctor_with(packs:&dynPacks,layout:Option<&ProjectLayout>,bundle:&str,project:&Path,exec:Option<&DoctorExec>,)->Result<DoctorReport,String>"),
    ("DOCTOR_TIMEOUT", "const:Duration"),
    ("DoctorLevel::Info", ""),
    ("DoctorLevel::Warn", ""),
    ("DoctorLevel::Error", ""),
    ("DoctorFinding.level", "DoctorLevel"),
    ("DoctorFinding.message", "String"),
    ("DoctorFinding.path", "Option<String>"),
    ("DoctorFinding.fix", "Option<String>"),
    ("DoctorReport.bundle", "String"),
    ("DoctorReport.script", "Option<String>"),
    ("DoctorReport.findings", "Vec<DoctorFinding>"),
    ("DoctorReport.log", "String"),
    ("DoctorReport::count", "fncount(&self,level:DoctorLevel)->usize"),
    ("DoctorReport::worst", "fnworst(&self)->Option<DoctorLevel>"),
];

const HOST: &str = "src/kernel/host.rs";
const RUNNER_HOST: &str = "src/runner/host.rs";
const LIB: &str = "src/lib.rs";

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf()
}

fn parse(file: &str) -> syn::File {
    let path = root().join(file);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    syn::parse_file(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn squash(tokens: impl ToTokens) -> String {
    tokens.to_token_stream().to_string().chars().filter(|c| !c.is_whitespace()).collect()
}

fn public(vis: &syn::Visibility) -> bool {
    matches!(vis, syn::Visibility::Public(_))
}

fn async_trait(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|a| a.path().segments.last().is_some_and(|s| s.ident == "async_trait"))
}

/// `expected` must all be in `found`, unchanged; anything else in `found` is an addition not yet
/// written down.
fn compare(what: &str, table: &str, expected: &[(&str, &str)], found: &[(String, String)]) -> Vec<String> {
    if std::env::var_os("FLOW_SURFACE").is_some_and(|v| v == "print") {
        println!("const {table}: &[(&str, &str)] = &[");
        for (name, shape) in found {
            println!("    ({name:?}, {shape:?}),");
        }
        println!("];");
    }
    let mut problems = Vec::new();
    for (name, shape) in expected {
        match found.iter().find(|(n, _)| n == name) {
            None => problems.push(format!("{what} `{name}` is gone: that breaks every host using it")),
            Some((_, actual)) if actual != shape => {
                problems.push(format!("{what} `{name}` changed from `{shape}` to `{actual}`: that breaks hosts"))
            }
            Some(_) => {}
        }
    }
    for (name, shape) in found {
        if !expected.iter().any(|(n, _)| n == name) {
            problems.push(format!(
                "{what} `{name}` (`{shape}`) is new: add it to {table} in tests/surface.rs and a line to the \
                 version section of docs/embed.*.md"
            ));
        }
    }
    problems
}

fn traits() -> Vec<(String, String)> {
    traits_in(HOST)
}

fn traits_in(file: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for item in parse(file).items {
        let syn::Item::Trait(t) = item else { continue };
        if !public(&t.vis) {
            continue;
        }
        let marker = if async_trait(&t.attrs) { "#[async_trait]" } else { "" };
        let bounds = if t.supertraits.is_empty() { String::new() } else { format!(":{}", squash(&t.supertraits)) };
        out.push((t.ident.to_string(), format!("{marker}pubtrait{}{}{bounds}", t.ident, squash(&t.generics))));
        for item in &t.items {
            if let syn::TraitItem::Fn(f) = item {
                let default = if f.default.is_some() { " = default" } else { "" };
                out.push((format!("{}::{}", t.ident, f.sig.ident), format!("{}{default}", squash(&f.sig))));
            }
        }
    }
    out
}

fn fields(fields: &syn::Fields) -> String {
    match fields {
        syn::Fields::Unit => String::new(),
        syn::Fields::Unnamed(u) => {
            format!("({})", u.unnamed.iter().map(|f| squash(&f.ty)).collect::<Vec<_>>().join(","))
        }
        syn::Fields::Named(n) => format!(
            "{{{}}}",
            n.named
                .iter()
                .map(|f| format!("{}:{}", f.ident.as_ref().unwrap(), squash(&f.ty)))
                .collect::<Vec<_>>()
                .join(",")
        ),
    }
}

fn types() -> Vec<(String, String)> {
    types_in(HOST, &["StoreError", "ChangeSet", "Event", "WorkItem", "Outcome", "Op", "Origin", "Withheld"])
}

/// The public fields and variants of the named structs and enums in `file`; a struct marked
/// `#[non_exhaustive]` says so.
fn types_in(file: &str, names: &[&str]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for item in parse(file).items {
        match item {
            syn::Item::Struct(s) if names.contains(&s.ident.to_string().as_str()) => {
                if s.attrs.iter().any(|a| a.path().is_ident("non_exhaustive")) {
                    out.push((format!("{}", s.ident), "#[non_exhaustive]".into()));
                }
                for f in s.fields.iter().filter(|f| public(&f.vis)) {
                    out.push((format!("{}.{}", s.ident, f.ident.as_ref().unwrap()), squash(&f.ty)));
                }
            }
            syn::Item::Enum(e) if names.contains(&e.ident.to_string().as_str()) => {
                if e.attrs.iter().any(|a| a.path().is_ident("non_exhaustive")) {
                    out.push((format!("{}", e.ident), "#[non_exhaustive]".into()));
                }
                for v in &e.variants {
                    out.push((format!("{}::{}", e.ident, v.ident), fields(&v.fields)));
                }
            }
            syn::Item::Type(t) if names.contains(&t.ident.to_string().as_str()) && public(&t.vis) => {
                out.push((format!("{}", t.ident), format!("type={}", squash(&t.ty))));
            }
            _ => {}
        }
    }
    for name in names {
        assert!(
            out.iter().any(|(n, _)| n == name || n.starts_with(&format!("{name}.")) || n.starts_with(&format!("{name}::"))),
            "`{name}` is not in {file}"
        );
    }
    out
}

/// The runner's host interface: the trait's methods, then what crosses it.
fn session_host() -> Vec<(String, String)> {
    let mut out = traits_in(RUNNER_HOST);
    out.extend(types_in(
        RUNNER_HOST,
        &["SessionId", "OpenSpec", "ToolSpec", "Opened", "SessionInfo", "Watch", "Frame", "TurnEnd", "Decision", "Note", "HostError"],
    ));
    out
}

/// What the runner offers: the public methods of its types, and its config's fields.
fn runner() -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (ty, file) in [("Runner", "src/runner/mod.rs"), ("CatalogPacks", "src/runner/mod.rs"), ("FlowTools", "src/runner/tools.rs"), ("ScriptedHost", "src/runner/testing.rs")] {
        for item in parse(file).items {
            let syn::Item::Impl(i) = item else { continue };
            if i.trait_.is_some() || i.attrs.iter().any(|a| a.path().is_ident("cfg")) {
                continue;
            }
            let syn::Type::Path(p) = &*i.self_ty else { continue };
            if p.path.segments.last().map(|s| s.ident.to_string()).as_deref() != Some(ty) {
                continue;
            }
            for item in &i.items {
                if let syn::ImplItem::Fn(f) = item {
                    if public(&f.vis) {
                        out.push((format!("{ty}::{}", f.sig.ident), squash(&f.sig)));
                    }
                }
            }
        }
    }
    out.extend(types_in("src/runner/mod.rs", &["RunnerConfig", "Changed"]));
    out.extend(types_in("src/runner/tools.rs", &["ToolReply"]));
    out.extend(types_in("src/runner/testing.rs", &["Turn"]));
    out.extend(types_in("src/runner/worktree.rs", &["EndError"]));
    out
}

/// The authoring tools: the host trait, what it is told, `AuthorTools`' methods, and the module's
/// public functions and constants.
fn author() -> Vec<(String, String)> {
    const FILE: &str = "src/author.rs";
    let mut out = traits_in(FILE);
    out.extend(types_in(FILE, &["Notice"]));
    for item in parse(FILE).items {
        match item {
            syn::Item::Impl(i) if i.trait_.is_none() => {
                let syn::Type::Path(p) = &*i.self_ty else { continue };
                let Some(ty) = p.path.segments.last().map(|s| s.ident.to_string()) else { continue };
                for item in &i.items {
                    if let syn::ImplItem::Fn(f) = item {
                        if public(&f.vis) {
                            out.push((format!("{ty}::{}", f.sig.ident), squash(&f.sig)));
                        }
                    }
                }
            }
            syn::Item::Fn(f) if public(&f.vis) => out.push((f.sig.ident.to_string(), squash(&f.sig))),
            syn::Item::Const(c) if public(&c.vis) => out.push((c.ident.to_string(), format!("const:{}", squash(&c.ty)))),
            _ => {}
        }
    }
    out
}

/// The doctor: its public function and constant, its types, the report's methods.
fn doctor() -> Vec<(String, String)> {
    const FILE: &str = "src/runner/doctor.rs";
    let mut out = Vec::new();
    for item in parse(FILE).items {
        match item {
            syn::Item::Fn(f) if public(&f.vis) => out.push((f.sig.ident.to_string(), squash(&f.sig))),
            syn::Item::Const(c) if public(&c.vis) => out.push((c.ident.to_string(), format!("const:{}", squash(&c.ty)))),
            syn::Item::Impl(i) if i.trait_.is_none() => {
                let syn::Type::Path(p) = &*i.self_ty else { continue };
                let Some(ty) = p.path.segments.last().map(|s| s.ident.to_string()) else { continue };
                for item in &i.items {
                    if let syn::ImplItem::Fn(f) = item {
                        if public(&f.vis) {
                            out.push((format!("{ty}::{}", f.sig.ident), squash(&f.sig)));
                        }
                    }
                }
            }
            _ => {}
        }
    }
    out.extend(types_in(FILE, &["DoctorLevel", "DoctorFinding", "DoctorReport"]));
    out
}

fn exports() -> Vec<(String, String)> {
    fn flatten(prefix: &str, tree: &syn::UseTree, out: &mut Vec<(String, String)>) {
        match tree {
            syn::UseTree::Path(p) => {
                let prefix = if prefix.is_empty() { p.ident.to_string() } else { format!("{prefix}::{}", p.ident) };
                flatten(&prefix, &p.tree, out);
            }
            syn::UseTree::Name(n) => out.push((n.ident.to_string(), prefix.to_string())),
            syn::UseTree::Rename(r) => out.push((r.rename.to_string(), format!("{prefix}::{}", r.ident))),
            syn::UseTree::Glob(_) => out.push((format!("{prefix}::*"), prefix.to_string())),
            syn::UseTree::Group(g) => g.items.iter().for_each(|t| flatten(prefix, t, out)),
        }
    }
    let mut out = Vec::new();
    for item in parse(LIB).items {
        match item {
            syn::Item::Use(u) if public(&u.vis) => flatten("", &u.tree, &mut out),
            syn::Item::Mod(m) if public(&m.vis) => out.push((m.ident.to_string(), "mod".into())),
            syn::Item::Const(c) if public(&c.vis) => out.push((c.ident.to_string(), format!("const:{}", squash(&c.ty)))),
            _ => {}
        }
    }
    out
}

fn builders() -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (ty, file) in BUILT {
        let before = out.len();
        for item in parse(file).items {
            let syn::Item::Impl(i) = item else { continue };
            if i.trait_.is_some() {
                continue;
            }
            let syn::Type::Path(p) = &*i.self_ty else { continue };
            if p.path.segments.last().map(|s| s.ident.to_string()).as_deref() != Some(ty) {
                continue;
            }
            for item in &i.items {
                if let syn::ImplItem::Fn(f) = item {
                    if public(&f.vis) {
                        out.push((format!("{ty}::{}", f.sig.ident), squash(&f.sig)));
                    }
                }
            }
        }
        assert!(out.len() > before, "`{ty}` has no public method in {file}");
    }
    out
}

#[test]
fn the_host_traits_keep_their_methods() {
    let problems = compare("trait item", "TRAITS", TRAITS, &traits());
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn what_the_traits_hand_over_keeps_its_shape() {
    let problems = compare("field or variant", "TYPES", TYPES, &types());
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn the_root_keeps_its_names() {
    let problems = compare("export", "EXPORTS", EXPORTS, &exports());
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn the_stores_and_packs_are_built_as_they_were() {
    let problems = compare("method", "BUILDERS", BUILDERS, &builders());
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn the_session_host_keeps_its_shape() {
    let problems = compare("session host item", "SESSION_HOST", SESSION_HOST, &session_host());
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn the_runner_offers_what_it_did() {
    let problems = compare("runner item", "RUNNER", RUNNER, &runner());
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn the_authoring_tools_keep_their_shape() {
    let problems = compare("authoring item", "AUTHOR", AUTHOR, &author());
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn the_doctor_keeps_its_shape() {
    let problems = compare("doctor item", "DOCTOR", DOCTOR, &doctor());
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}
