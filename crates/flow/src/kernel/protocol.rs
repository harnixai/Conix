//! The protocol layer: the text the module puts before a skill's body in a session task.
//!
//! What a session is opened with — its scene (so how it hands in), its output contract when it
//! hands in by structured output, its model and place — it keeps for good. Tasks that may share
//! a session (`per_run`, or the same `{key}` expression) must therefore agree on all of them;
//! validation says so, and the module refuses to put a task into a shared session opened
//! otherwise. What a task may do is not kept by the session: the module judges each call against
//! the permissions of the task the turn works on (xops-04 §3). Tool patterns are names or `ns__*`
//! groups ([`guard_problem`], [`rule_tool`]).
//!
//! It is generated from the station's definition — what to hand in, how, what
//! may be done, how the station is judged — so a skill only has to say how
//! to do the work well. Where the two disagree, the protocol wins.

use serde_json::Value;

use std::collections::BTreeMap;

use super::def::{Executor, ExitCond, FlowDef, Guard, Station};
use super::host::Delivery;
use super::parts::{Effect, GateDef, GateKind, Granted};

/// The name of the engine's tool a session hands a structured output in with.
pub const STRUCTURED_OUTPUT_TOOL: &str = "StructuredOutput";

/// Whether `name` matches any of `patterns` (`prefix*` matches every name with that prefix).
pub fn matches_any(patterns: &[String], name: &str) -> bool {
    patterns.iter().any(|p| match p.strip_suffix('*') {
        Some(prefix) => name.starts_with(prefix),
        None => p == name,
    })
}

/// What is wrong with a guarded-tool pattern, if anything. A pattern is a tool's exact name or
/// a namespace group `ns__*` (every tool under `ns`, which the engine's permission rules match
/// at `__` boundaries); nothing else can be written as a `deny` rule, so nothing else is
/// accepted — a pattern that would be dropped would silently weaken the guard.
pub fn guard_problem(pattern: &str) -> Option<String> {
    let bad = |why: &str| Some(format!("guarded tool pattern {pattern:?}: {why}"));
    if pattern.trim().is_empty() || pattern.trim() != pattern {
        return bad("empty or padded");
    }
    match pattern.strip_suffix('*') {
        None if pattern.contains('*') => bad("`*` only goes at the end, after `__`"),
        None => None,
        Some(prefix) => match prefix.strip_suffix("__") {
            Some(ns) if !ns.is_empty() && !ns.contains('*') => None,
            _ => bad(
                "a group must be a namespace, `ns__*` — the engine's permission rules cannot \
                 express another prefix; list the tools one by one",
            ),
        },
    }
}

/// Every problem of a guarded-tool list ([`guard_problem`]).
pub fn guard_problems(guarded: &[String]) -> Vec<String> {
    guarded.iter().filter_map(|g| guard_problem(g)).collect()
}

/// The tool name an engine permission rule gives for a pattern: the name, or for a group
/// `ns__*` its namespace `ns` (the engine matches rules at `__` boundaries). A pattern
/// [`guard_problem`] refuses is taken as widely as a rule can say: up to its last `__`, or as
/// written.
pub fn rule_tool(pattern: &str) -> String {
    match pattern.strip_suffix('*') {
        None => pattern.to_string(),
        Some(prefix) => match prefix.strip_suffix("__") {
            Some(ns) if !ns.is_empty() => ns.to_string(),
            _ => match prefix.rfind("__") {
                Some(i) if i > 0 => prefix[..i].to_string(),
                _ => prefix.to_string(),
            },
        },
    }
}

/// A session's `ask` permission rules for tool patterns, each rule once: every call of those
/// tools comes to be judged.
pub fn ask_rules(patterns: &[String]) -> Value {
    let mut tools: Vec<String> = vec![];
    for p in patterns {
        let t = rule_tool(p);
        if !tools.contains(&t) {
            tools.push(t);
        }
    }
    Value::Array(
        tools
            .into_iter()
            .map(|t| serde_json::json!({"source": "session", "behavior": "ask", "tool_name": t}))
            .collect(),
    )
}

/// A SKILL.md body without its front matter.
pub fn skill_body(text: &str) -> String {
    let t = text.trim_start();
    let body = t
        .strip_prefix("---\n")
        .and_then(|r| r.split_once("\n---").map(|(_, b)| b))
        .unwrap_or(t);
    body.trim().to_string()
}

/// A skill's text with `${output_dir}` put in: the one reference a skill may say, so it can name
/// where the run's deliverables go. Without an output directory it is left as written.
pub fn skill_with_output_dir(text: &str, output_dir: Option<&str>) -> String {
    match output_dir {
        Some(dir) => text.replace("${output_dir}", dir),
        None => text.to_string(),
    }
}

/// A child's skill with `${parent.output_dir}` put in (`refs::parent_output_dir`): where the spec
/// side its parent forked is. Only this path of the parent: a child in a worktree of its own reads
/// that copy, never its parent's directory. A run of no parent leaves it as written.
pub fn skill_with_parent_output_dir(text: &str, parent_output_dir: Option<&str>) -> String {
    match parent_output_dir {
        Some(dir) => text.replace("${parent.output_dir}", dir),
        None => text.to_string(),
    }
}

/// The whole first message a session task's session is sent: the protocol layer, the rules it
/// works under (`rules`: name and text), then the skill's body under its name (`skill`: name and
/// SKILL.md text).
pub fn task_message(protocol: &str, rules: &[(String, String)], skill: Option<(&str, &str)>) -> String {
    let mut text = protocol.to_string();
    if !rules.is_empty() {
        text.push_str(
            "\n\n## Rules\n\nThese hold for the whole flow. They are not checked here by \
             reading your words: keep to them.\n",
        );
        for (name, body) in rules {
            let (title, body) = super::parts::rule_parts(name, body);
            text.push_str(&format!("\n### {title} (`{name}`)\n\n{body}\n"));
        }
    }
    if let Some((name, body)) = skill {
        text.push_str(&format!("\n\n## Skill `{name}`\n\n{}\n", skill_body(body)));
    }
    text
}

/// What one session task is told before its skill.
pub struct TaskContext<'a> {
    pub def: &'a FlowDef,
    pub station: &'a Station,
    pub run: &'a str,
    pub subject: &'a str,
    pub round: u32,
    pub task: &'a str,
    pub item: Option<&'a Value>,
    /// The tools the host refuses unless a permission allows them (`Engine::with_guarded`).
    pub guarded: &'a [String],
    /// What the task works under, references resolved.
    pub permissions: &'a [Granted],
    /// The task's write allow-list (`Station.writes`), resolved.
    pub writes: Option<&'a super::parts::WriteScope>,
    /// The run's pinned gates, for the station's `gate` exits.
    pub gates: &'a BTreeMap<String, GateDef>,
    /// How the output is handed in.
    pub delivery: Delivery,
    /// The task's executor: a sub-agent task (`kind: agent`) and a task in the main session
    /// are told so.
    pub executor: Option<&'a Executor>,
    /// How a call no permission speaks for is judged (the flow's `guard`).
    pub guard: Guard,
    /// Where the run works: the project (or its worktree), else the run's own directory.
    pub root: Option<&'a str>,
    /// Where the run's deliverables go, resolved.
    pub output_dir: Option<&'a str>,
    /// The run's bundle's data directory (in Conix), when it is a bundle's.
    pub data_dir: Option<&'a str>,
    /// The commands of the run's bundle, by name (in Conix): run with `flow_command`.
    pub commands: &'a [String],
    /// Why this round started over, when a rework started it.
    pub reworked: Option<&'a super::run::ReworkRec>,
}

/// What a sub-agent task's sub-agent is named by (the `Agent` tool's `description`), so the
/// module can tell it apart among the main session's tasks.
pub fn agent_tag(run: &str, station: &str, task: &str) -> String {
    format!("flow:{run}/{station}/{task}")
}

/// Why the round started over: what was not met where, so the session fixes that and not
/// something else.
fn reworked_text(r: &super::run::ReworkRec) -> String {
    let mut s = match &r.from {
        Some(from) => format!("- This round starts over because station `{from}` was not met:\n"),
        None => format!("- This round starts over: {}\n", r.reason),
    };
    for c in &r.unmet {
        s.push_str(&format!("  - {}: {}\n", c.label, c.explain()));
    }
    s
}

/// What a `check` gate asks for, said plainly: the session can make sure of it before handing in.
fn check_text(g: &GateDef) -> String {
    use super::parts::CheckKind as K;
    let list = |v: &[String]| v.iter().map(|p| format!("`{p}`")).collect::<Vec<_>>().join(", ");
    let schema = || g.schema.as_ref().map(|v| format!("```json\n{}\n```", pretty(v))).unwrap_or_default();
    match g.check {
        Some(K::Files) => {
            let mut t = format!("It checks that each of {} names a file", list(&g.paths));
            if g.non_empty != Some(false) {
                t.push_str(" that is not empty");
            }
            if !g.not_containing.is_empty() {
                t.push_str(&format!(" and holds none of {}", list(&g.not_containing)));
            }
            t.push('.');
            t
        }
        Some(K::Schema) => format!(
            "It reads every file of `{}`{} and checks it against this JSON Schema:\n\n{}",
            g.file.as_deref().unwrap_or_default(),
            g.read_as
                .map(|a| format!(" (as {})", serde_json::to_value(a).ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_default()))
                .unwrap_or_default(),
            schema()
        ),
        Some(K::Text) => {
            let mut parts = vec![];
            if !g.matches.is_empty() {
                parts.push(format!("match each of {}", list(&g.matches)));
            }
            if !g.not_matches.is_empty() {
                parts.push(format!("match none of {}", list(&g.not_matches)));
            }
            format!("Every file of `{}` must {} (regular expressions).", g.file.as_deref().unwrap_or_default(), parts.join(" and "))
        }
        Some(K::Output) => format!(
            "It checks {} against this JSON Schema:\n\n{}",
            if g.value.is_null() { "the run's context".to_string() } else { format!("`{}`", g.value) },
            schema()
        ),
        Some(K::Sealed) => "It checks that no file an earlier gate of this run read has changed since.".into(),
        None => String::new(),
    }
}

pub fn render(t: &TaskContext) -> String {
    let st = t.station;
    let title = if st.title.is_empty() {
        &st.id
    } else {
        &st.title
    };
    let mut s = String::from(
        "## Flow protocol\n\n\
         Generated from the flow definition. It cannot be changed, and where the skill below \
         disagrees with it, this protocol wins.\n\n",
    );
    s.push_str(&format!(
        "- Run `{}` of flow `{}`, subject `{}`.\n- Station `{}` ({title}), round {}; your task is `{}`.\n",
        t.run, t.def.name, t.subject, st.id, t.round, t.task
    ));
    if let Some(item) = t.item {
        s.push_str(&format!("- Your item:\n\n```json\n{}\n```\n", pretty(item)));
    }
    if let Some(r) = t.reworked {
        s.push_str(&reworked_text(r));
    }
    if t.executor.is_some_and(Executor::in_main) {
        s.push_str(
            "- You are this run's main agent: this message is one task of the run, and the other \
             messages of this session belong to other tasks of it.\n",
        );
    }
    if let Some(Executor::Agent {
        agent_type, model, ..
    }) = t.executor
    {
        let mut how = vec![format!(
            "`description: \"{}\"`",
            agent_tag(t.run, &st.id, t.task)
        )];
        match agent_type {
            Some(ty) => how.push(format!("`subagent_type: \"{ty}\"`")),
            // The engine's plain sub-agent: it runs on the main session's scene with its tools,
            // and no definition of it is written anywhere — the run may work in a person's project.
            None => how.push("no `subagent_type`".into()),
        }
        if let Some(m) = model {
            how.push(format!("`model: \"{m}\"`"));
        }
        s.push_str(&format!(
            "- **This task is a sub-agent's.** Do not do it yourself: call the `Agent` tool once, \
             with {} and a prompt that gives the sub-agent the task — the item, the contract, \
             the rules and the skill below — and tells it to reply with the result only. When it \
             answers, check its result against the contract and hand it in with `flow_submit`; if \
             it falls short, call it again with what is missing. A submission is taken only once a \
             sub-agent with that description has answered.\n",
            how.join(", ")
        ));
    }
    match &st.output {
        Some(schema) => s.push_str(&format!(
            "- Hand in one JSON object satisfying this contract:\n\n```json\n{}\n```\n",
            pretty(schema)
        )),
        None => s.push_str(
            "- There is no output contract; hand in a JSON object summarising what you did.\n",
        ),
    }
    match t.delivery {
        Delivery::FlowSubmit => s.push_str(
            "- Submit with `flow_submit {output}` once the work is done; an accepted submission ends \
             your turn, so do everything else first. A refused one says what to fix: fix it and submit \
             again. Check what is still missing with \
             `flow_state`, not by your own judgement.\n",
        ),
        Delivery::StructuredOutput => s.push_str(&format!(
            "- Hand the output in by calling the `{STRUCTURED_OUTPUT_TOOL}` tool with the output as \
             its input, once the work is done; it is checked against the contract on the spot, and \
             you may call it again until it is accepted. When your turn ends, the flow takes the \
             last output you handed in; if the station still lacks something, the next message \
             says what, and you hand in again.\n"
        )),
    }
    s.push_str(&format!(
        "- The station passes only when all of these hold: {}.\n",
        exits(st)
    ));
    for e in &st.exit {
        let ExitCond::Gate { gate, .. } = e else { continue };
        let Some(g) = t.gates.get(gate) else { continue };
        let what = if g.description.is_empty() { g.label().to_string() } else { g.description.clone() };
        match g.kind {
            GateKind::Tool => s.push_str(&format!(
                "- Gate `{gate}`: {what} It calls `{}` with {}; you may call it yourself before handing in.\n",
                g.tool.as_deref().unwrap_or_default(),
                g.args
            )),
            GateKind::Command if g.plan.is_some() => s.push_str(&format!(
                "- Gate `{gate}`: {what} It runs the commands the project declared for this work once your output is in.\n"
            )),
            GateKind::Command => s.push_str(&format!(
                "- Gate `{gate}`: {what} It runs `{}` once your output is in.\n",
                g.command.as_deref().unwrap_or_default()
            )),
            GateKind::Check => s.push_str(&format!("- Gate `{gate}`: {what} {}\n", check_text(g))),
            GateKind::Script if g.script.is_some() => s.push_str(&format!(
                "- Gate `{gate}`: {what} A script reads the run's files once your output is in.\n"
            )),
            GateKind::Script | GateKind::Host => s.push_str(&format!("- Gate `{gate}`: {what}\n")),
        }
    }
    let task_gates: Vec<String> = st
        .task_exit
        .iter()
        .filter_map(|e| match e {
            ExitCond::Gate { gate, .. } => Some(match t.gates.get(gate).filter(|g| !g.description.is_empty()) {
                Some(g) => format!("`{gate}` ({})", g.description),
                None => format!("`{gate}`"),
            }),
            _ => None,
        })
        .collect();
    if !task_gates.is_empty() {
        s.push_str(&format!(
            "- What you hand in is taken only once it passes these checks of your own task: {}. They run \
             when you hand in; until they answer, the hand-in waits. If one does not pass, it is not \
             taken: what it found comes back to you — fix the work and hand in again, as for an output \
             the contract refuses.\n",
            task_gates.join("; ")
        ));
    }
    s.push_str(&permissions_text(t.permissions, t.guarded, t.guard, t.root));
    if let Some(w) = t.writes {
        let list = if w.globs.is_empty() {
            "nothing in the project".to_string()
        } else {
            w.globs.iter().map(|g| format!("`{g}`")).collect::<Vec<_>>().join(", ")
        };
        s.push_str(&format!(
            "- Write scope: inside the project this task may only write {list}, besides the run's own directory. \
             Write, Edit and NotebookEdit anywhere else in the project are refused. Shell commands are not \
             checked, but stay in the scope all the same.\n"
        ));
    }
    if let Some(dir) = t.output_dir {
        s.push_str(&format!(
            "- Deliverables — what the task produces for people to read — go in `{dir}`, the run's \
             output directory (it exists).\n"
        ));
    }
    if !st.deliverables.is_empty() {
        s.push_str("- This station hands in these files, in the run's output directory:\n");
        for d in &st.deliverables {
            let what = if d.description.is_empty() { String::new() } else { format!(" — {}", d.description) };
            let from = if d.template.is_some() {
                format!(" (it starts from a skeleton already there: write over it, its `{}` mark included)", crate::bundle::TEMPLATE_MARK)
            } else {
                String::new()
            };
            s.push_str(&format!("  - `{}`{what}{from}\n", d.path));
        }
    }
    if let Some(dir) = t.data_dir {
        s.push_str(&format!(
            "- What lasts beyond this run — the flow's own data, kept in the project — is in `{dir}`: \
             read it, and change it only with the flow's commands.\n"
        ));
    }
    if !t.commands.is_empty() {
        s.push_str(&format!(
            "- The flow's commands: {}. Run one with `flow_command {{command, args}}` (`args` a list of \
             strings, as on a command line; `[\"help\"]` (or no `args`) answers its usage without running it). Structured data the flow keeps \
             (records, ledgers, deltas) is written with them, not by hand.\n",
            t.commands.iter().map(|c| format!("`{c}`")).collect::<Vec<_>>().join(", ")
        ));
    }
    s.push_str(
        "- No one answers questions while the task works: decide for yourself, and say in what you \
         hand in what you assumed. A person looks at the work where the flow asks them to.\n",
    );
    match t.delivery {
        Delivery::FlowSubmit => s.push_str(
            "- Rework and cancellation are not yours to decide: propose them with \
             `flow_propose {kind: rework|cancel, to?, reason}` and a person decides. You cannot confirm \
             or force a station.\n",
        ),
        Delivery::StructuredOutput => s.push_str(
            "- Rework and cancellation are not yours to decide: if you cannot do the task, or it needs \
             an earlier station done again, say so in your reply and a person decides. You cannot \
             confirm or force a station.\n",
        ),
    }
    // The points are the definition's: a proposal to go anywhere else is refused, so the session
    // is told where it may send the run back before it tries.
    let points = st.rework_points();
    if points.is_empty() {
        s.push_str("- This station names no station to go back to: a rework cannot be asked for from here.\n");
    } else {
        s.push_str(&format!(
            "- A rework from here may go back to {} only. When what is wrong was made in an earlier \
             station, ask to go back there rather than patching it here.\n",
            points.iter().map(|p| format!("`{p}`")).collect::<Vec<_>>().join(", ")
        ));
    }
    s
}

/// What the task may do, as the session is told: each permission, then what becomes of a call none
/// speaks for — under `strict` the tools refused unless one allows them, under `auto` the project
/// to work in and the outside refused.
fn permissions_text(granted: &[Granted], guarded: &[String], guard: Guard, root: Option<&str>) -> String {
    let mut s = String::from(
        "- The flow judges each tool call against these permissions (deny over ask over allow); a \
         call refused says why — do not try it another way. A call a person is asked about waits for \
         their answer.\n",
    );
    if granted.is_empty() {
        s.push_str("  - (no permissions)\n");
    }
    for g in granted {
        let p = &g.permission;
        let mut scope = vec![];
        if !p.paths.is_empty() {
            scope.push(format!("paths {}", p.paths.join(", ")));
        }
        if !p.commands.is_empty() {
            scope.push(format!("commands {}", p.commands.join(", ")));
        }
        for (k, v) in &p.args {
            scope.push(format!("{k} {}", v.join(", ")));
        }
        let scope = if scope.is_empty() { String::new() } else { format!(" — {}", scope.join("; ")) };
        let verb = match p.effect {
            Effect::Allow => "allowed",
            Effect::Ask => "a person is asked",
            Effect::Deny => "refused",
        };
        let msg = if p.message.is_empty() { String::new() } else { format!(": {}", p.message) };
        s.push_str(&format!("  - {} {verb}{scope} ({}){msg}\n", p.tools.join(", "), g.from));
    }
    if guard == Guard::Auto {
        let place = match root {
            Some(r) => format!("the project (`{r}`)"),
            None => "the project".to_string(),
        };
        s.push_str(&format!(
            "- Where no permission speaks, work freely inside {place}: no one is asked. A path outside \
             it is refused unless a permission's paths name it — keep your work inside it.\n"
        ));
    } else if guarded.is_empty() {
        s.push_str("- No tool is refused unless a permission says so.\n");
    } else {
        s.push_str(&format!(
            "- Refused unless a permission allows them: {}. Do not change anything outside the flow otherwise.\n",
            guarded.join(", ")
        ));
    }
    s
}

fn exits(st: &Station) -> String {
    let labels: Vec<String> = st.exit.iter().map(ExitCond::label).collect();
    if labels.is_empty() {
        "(none)".into()
    } else {
        labels.join("; ")
    }
}

fn pretty(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_else(|_| v.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn body_drops_front_matter() {
        assert_eq!(skill_body("---\nname: x\n---\n\nBody\n"), "Body");
        assert_eq!(skill_body("Just text"), "Just text");
    }

    #[test]
    fn a_group_is_asked_by_its_namespace() {
        let v = |xs: &[&str]| xs.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let rules = ask_rules(&v(&["Bash", "mcp__db__*", "mcp__db__insert", "Note*", "Bash"]));
        let names: Vec<&str> = rules
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["tool_name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["Bash", "mcp__db", "mcp__db__insert", "Note"]);
        assert!(rules.as_array().unwrap().iter().all(|r| r["behavior"] == "ask"));
    }

    #[test]
    fn guarded_patterns_are_names_or_namespace_groups() {
        assert_eq!(guard_problem("Bash"), None);
        assert_eq!(guard_problem("mcp__db__*"), None);
        for bad in ["Note*", "mcp__db_*", "__*", "a*b", "", " Bash", "mcp__*__*"] {
            assert!(guard_problem(bad).is_some(), "{bad:?}");
        }
    }

    static M1: std::sync::LazyLock<Value> = std::sync::LazyLock::new(|| serde_json::json!("m1"));

    fn ctx<'a>(def: &'a FlowDef, granted: &'a [Granted], gates: &'a BTreeMap<String, GateDef>, guarded: &'a [String], delivery: Delivery) -> TaskContext<'a> {
        TaskContext {
            def,
            station: &def.stations[0],
            run: "demo-1",
            subject: "repo",
            round: 1,
            task: &def.stations[0].id,
            item: Some(&M1),
            guarded,
            permissions: granted,
            writes: None,
            gates,
            delivery,
            executor: None,
            guard: Guard::Strict,
            root: None,
            output_dir: None,
            data_dir: None,
            commands: &[],
            reworked: None,
        }
    }

    #[test]
    fn a_session_is_told_where_a_rework_from_its_station_may_go() {
        let def = FlowDef::parse(
            "name: d\nstations: [{id: c, needs: [], executor: {kind: session, scene: harnix}, rework_to: [a], on_unmet: {rework_to: b, max: 1}, exit: [{kind: gate, gate: g, rework_to: c}]}, {id: a}, {id: b}]",
        )
        .unwrap();
        let gates = BTreeMap::new();
        let t = render(&ctx(&def, &[], &gates, &[], Delivery::FlowSubmit));
        assert!(t.contains("may go back to `a`, `b`, `c` only") && t.contains("made in an earlier station"), "{t}");
        let def = FlowDef::parse("name: d\nstations: [{id: a, executor: {kind: session, scene: harnix}}]").unwrap();
        let t = render(&ctx(&def, &[], &gates, &[], Delivery::StructuredOutput));
        assert!(t.contains("names no station to go back to"), "{t}");
    }

    #[test]
    fn structured_output_is_the_default_way_in() {
        let def = FlowDef::parse(
            "name: d\nstations: [{id: a, executor: {kind: session, scene: harnix}, skill: s, output: {type: object}, exit: [{kind: output}]}]",
        )
        .unwrap();
        let t = render(&ctx(&def, &[], &BTreeMap::new(), &[], Delivery::StructuredOutput));
        assert!(t.contains("`StructuredOutput`"), "{t}");
        assert!(!t.contains("flow_submit") && !t.contains("flow_propose"), "{t}");
        assert!(t.contains("No tool is refused"), "{t}");
    }

    #[test]
    fn a_sub_agent_without_a_type_is_the_engines_plain_one() {
        let def = FlowDef::parse(
            "name: d\nstations: [{id: a, executor: {kind: agent}, skill: s, output: {type: object}, exit: [{kind: output}]}]",
        )
        .unwrap();
        let gates = BTreeMap::new();
        let mut c = ctx(&def, &[], &gates, &[], Delivery::FlowSubmit);
        c.executor = def.stations[0].executor.as_ref();
        let t = render(&c);
        assert!(t.contains("no `subagent_type`") && !t.contains("subagent_type: "), "{t}");
        assert!(t.contains("reply with the result only"), "{t}");
    }

    #[test]
    fn layer_comes_from_the_station() {
        let def = FlowDef::parse(
            r#"
name: demo
stations:
  - id: analyze
    executor: {kind: session, scene: harnix}
    skill: analyze
    output: {type: object, required: [findings]}
    exit: [{kind: output}, {kind: gate, gate: counted}]
"#,
        )
        .unwrap();
        let granted = vec![Granted {
            permission: serde_yaml::from_str("{effect: allow, tools: [x.findings_add], message: only findings}").unwrap(),
            from: "station analyze".into(),
        }];
        let gates: BTreeMap<String, GateDef> = [(
            "counted".to_string(),
            serde_yaml::from_str("{name: counted, kind: tool, tool: count, args: {run: '${run}'}, assert: [{path: total, eq: 0}]}").unwrap(),
        )]
        .into();
        let t = render(&ctx(&def, &granted, &gates, &["Bash".to_string()], Delivery::FlowSubmit));
        for want in [
            "demo-1",
            "findings",
            "x.findings_add allowed (station analyze): only findings",
            "flow_submit",
            "flow_propose",
            "`count`",
            "\"m1\"",
            "Refused unless a permission allows them: Bash",
        ] {
            assert!(t.contains(want), "missing {want}: {t}");
        }
    }

    #[test]
    fn auto_says_where_the_task_works_and_where_its_deliverables_go() {
        let def = FlowDef::parse(
            "name: d\nstations: [{id: a, executor: {kind: session, scene: harnix}, skill: s, output: {type: object}, exit: [{kind: output}]}]",
        )
        .unwrap();
        let gates = BTreeMap::new();
        let guarded = ["Bash".to_string()];
        let mut c = ctx(&def, &[], &gates, &guarded, Delivery::FlowSubmit);
        c.guard = Guard::Auto;
        c.root = Some("/p");
        c.output_dir = Some("/p/flows/d-2026111601");
        let t = render(&c);
        assert!(t.contains("work freely inside the project (`/p`)") && t.contains("A path outside"), "{t}");
        assert!(!t.contains("Refused unless a permission allows them"), "{t}");
        assert!(t.contains("go in `/p/flows/d-2026111601`"), "{t}");
        assert!(t.contains("No one answers questions"), "{t}");
        c.guard = Guard::Strict;
        let t = render(&c);
        assert!(t.contains("Refused unless a permission allows them: Bash") && !t.contains("work freely"), "{t}");
    }

    #[test]
    fn a_skill_may_name_the_output_directory() {
        assert_eq!(skill_with_output_dir("Write ${output_dir}/report.md.", Some("/p/flows/x-01")), "Write /p/flows/x-01/report.md.");
        assert_eq!(skill_with_output_dir("Write ${output_dir}/r.md, not ${run}.", None), "Write ${output_dir}/r.md, not ${run}.");
        let both = skill_with_output_dir("Read ${parent.output_dir}/spec-delta.yaml, write ${output_dir}/design.md.", Some("/w/c/o"));
        assert_eq!(skill_with_parent_output_dir(&both, Some("/w/c/p")), "Read /w/c/p/spec-delta.yaml, write /w/c/o/design.md.");
        assert_eq!(skill_with_parent_output_dir("Read ${parent.output_dir}/a.", None), "Read ${parent.output_dir}/a.");
    }

    #[test]
    fn rules_come_before_the_skill() {
        let m = task_message("P", &[("no-secrets".into(), "# No secrets\n\nNever paste keys.".into())], Some(("s", "Do it.")));
        let (r, k) = (m.find("### No secrets (`no-secrets`)").unwrap(), m.find("## Skill `s`").unwrap());
        assert!(r < k, "{m}");
        assert!(m.contains("Never paste keys."));
    }
}
