//! LIVE 的统计（testing.md §8.2）：每个运行（连同子运行）每一站、每个模型的轮数、用时与 token（输入、输出、缓存读、
//! 缓存写），按模型汇总，再拿各家的额度台账对一遍账。
//!
//! 从项目里的运行记录（`flow-runs/<运行>.json`）算：worktree 的运行合回项目之后，它过程目录里的报告就跟着 worktree 没了，
//! 运行记录还在。模型是调用实际去的那个（记录里的 `by_model`，引擎的 `served`）：一站的主会话在 Claude 上、它派的子
//! Agent 在 DeepSeek 上是常事，按站声明的模型记会把整站算到一家头上。没归到哪个模型的（旁路调用：压缩、记忆）单列一行。
//! 用例结束、拍快照时打一张表，并追加一行进 `target/tmp/live-stats.jsonl`（连同每一行），看得到历次的走势。

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{Value, json};

use super::Live;

/// 没归到哪个模型的那部分。
const UNNAMED: &str = "（未归属）";

/// 输入、输出、缓存读、缓存写。
type T4 = [u64; 4];

/// 运行记录里 `${settings.<路径>}` 的值：钉在运行里的设置。
fn resolve(v: &Value, settings: &Value) -> Option<String> {
    let s = v.as_str()?;
    match s
        .strip_prefix("${settings.")
        .and_then(|r| r.strip_suffix('}'))
    {
        Some(path) => path
            .split('.')
            .try_fold(settings, |v, k| v.get(k))
            .and_then(Value::as_str)
            .map(String::from),
        None => Some(s.to_string()),
    }
}

fn t4(u: &Value) -> T4 {
    let n = |k: &str| u[k].as_u64().unwrap_or(0);
    [
        n("input_tokens"),
        n("output_tokens"),
        n("cache_read_input_tokens"),
        n("cache_creation_input_tokens"),
    ]
}

fn add(a: &mut T4, b: T4) {
    for i in 0..4 {
        a[i] += b[i];
    }
}

/// 计费口径（与额度台账一样）：输入 + 缓存写 + 输出，缓存读不算。
fn billed(t: &T4) -> u64 {
    t[0] + t[1] + t[3]
}

/// 一份用量（站的 `spent`、任务的 `usage`、运行的 `usage_other`）按模型拆开，加进 `into`；没拆开的那部分记到
/// `fallback`（旧记录没有 `by_model` 时就是站声明的模型），拆开了还剩下的记到 [`UNNAMED`]。
fn split(u: &Value, fallback: &str, into: &mut BTreeMap<String, T4>) {
    let whole = t4(u);
    let by = u["by_model"].as_object();
    let Some(by) = by.filter(|b| !b.is_empty()) else {
        if whole.iter().any(|n| *n > 0) {
            add(into.entry(fallback.to_string()).or_default(), whole);
        }
        return;
    };
    let mut named = T4::default();
    for (m, t) in by {
        let t = t4(t);
        add(&mut named, t);
        add(into.entry(m.clone()).or_default(), t);
    }
    let rest: T4 = std::array::from_fn(|i| whole[i].saturating_sub(named[i]));
    if rest.iter().any(|n| *n > 0) {
        add(into.entry(UNNAMED.into()).or_default(), rest);
    }
}

/// 一个运行与它的子运行（深度优先），按 id。
fn tree(lv: &Live, run: &str) -> Vec<(String, Value)> {
    let mut out = vec![];
    let mut todo = vec![run.to_string()];
    while let Some(id) = todo.pop() {
        let Some(rec) = lv.try_state(&format!("flow-runs/{id}.json")) else {
            continue;
        };
        for st in rec["stations"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(_, s)| s)
        {
            for t in st["tasks"].as_array().into_iter().flatten() {
                if let Some(c) = t["child"].as_str() {
                    todo.push(c.to_string());
                }
            }
        }
        out.push((id, rec));
    }
    out
}

/// 这几个运行的每一站、每个模型一行：`{run, station, model, status, rounds, ms, tokens: [in, out, cache_read, cache_write]}`。
/// 一站的轮数、用时记在它的第一行上，免得按行加起来翻倍。
pub fn rows(lv: &Live, runs: &[String]) -> Vec<Value> {
    let mut out = vec![];
    for run in runs {
        for (id, rec) in tree(lv, run) {
            let settings = &rec["parts"]["settings"];
            let main = resolve(&rec["def"]["main"]["model"], settings);
            for def in rec["def"]["stations"].as_array().into_iter().flatten() {
                let sid = def["id"].as_str().unwrap_or_default();
                let st = &rec["stations"][sid];
                if st.is_null() {
                    continue;
                }
                let ex = &def["executor"];
                let forks = def["tasks"]
                    .as_array()
                    .is_some_and(|t| t.iter().any(|t| t["executor"]["kind"] == "subflow"));
                let declared = match ex["kind"].as_str() {
                    _ if forks => Some("（子运行）".into()),
                    Some("agent") => resolve(&ex["model"], settings).or(main.clone()),
                    Some("session") => main.clone(),
                    _ => None,
                }
                .unwrap_or_else(|| "—".into());
                let mut by: BTreeMap<String, T4> = BTreeMap::new();
                split(&st["spent"], &declared, &mut by);
                for t in st["tasks"].as_array().into_iter().flatten() {
                    split(&t["usage"], &declared, &mut by);
                }
                let ms = match (st["entered_at"].as_u64(), st["left_at"].as_u64()) {
                    (Some(a), Some(b)) => b.saturating_sub(a),
                    _ => 0,
                };
                let rounds = st["rounds_total"]
                    .as_u64()
                    .unwrap_or(st["round"].as_u64().unwrap_or(0));
                if by.is_empty() {
                    by.insert(declared.clone(), T4::default());
                }
                for (i, (model, tokens)) in by.into_iter().enumerate() {
                    let first = i == 0;
                    out.push(json!({
                        "run": id, "station": sid, "model": model, "status": st["status"],
                        "rounds": if first { rounds } else { 0 }, "ms": if first { ms } else { 0 },
                        "tokens": tokens,
                    }));
                }
            }
            // 主会话里不属于哪一站的那些轮（启动时、站与站之间）。
            let mut other = BTreeMap::new();
            split(
                &rec["usage_other"],
                main.as_deref().unwrap_or("—"),
                &mut other,
            );
            for (model, tokens) in other {
                out.push(json!({"run": id, "station": "（站外）", "model": model,
                                "status": "", "rounds": 0, "ms": 0, "tokens": tokens}));
            }
        }
    }
    out
}

/// 各家额度台账（`<CONIX_HOME>/quota/<provider>.json`）原样。
pub fn quota(lv: &Live) -> Value {
    let dir = lv.home.path().join("quota");
    let mut out = serde_json::Map::new();
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e
            .file_name()
            .to_string_lossy()
            .trim_end_matches(".json")
            .to_string();
        if let Ok(t) = std::fs::read_to_string(e.path())
            && let Ok(v) = serde_json::from_str(&t)
        {
            out.insert(name, v);
        }
    }
    Value::Object(out)
}

/// 模型 → provider，照实例的 `settings.json`。
fn providers(lv: &Live) -> BTreeMap<String, String> {
    let Ok(t) = std::fs::read_to_string(lv.home.path().join("settings.json")) else {
        return BTreeMap::new();
    };
    let v: Value = serde_json::from_str(&t).unwrap_or_default();
    let mut out = BTreeMap::new();
    for p in v["providers"].as_array().into_iter().flatten() {
        let id = p["id"].as_str().unwrap_or_default();
        for m in p["models"].as_array().into_iter().flatten() {
            if let Some(m) = m.as_str() {
                out.insert(m.to_string(), id.to_string());
            }
        }
    }
    out
}

fn k(n: u64) -> String {
    if n >= 10_000 {
        format!("{:.1}k", n as f64 / 1000.0)
    } else {
        n.to_string()
    }
}

/// 这一处的统计：打一张表（stderr），回 `{rows, by_model, quota, ledger}`。`ledger` 是每家的对账：台账记的、运行里
/// 记到这家模型名下的（计费口径），差的是运行之外的调用（实例的会话命名这类）与没归属的旁路调用。
pub fn report(lv: &Live, what: &str, runs: &[String]) -> Value {
    let rows = rows(lv, runs);
    let mut by_model: BTreeMap<String, T4> = BTreeMap::new();
    let mut text = format!(
        "==== 统计：{what}\n{:<26} {:<20} {:<20} {:>3} {:>6} {:>8} {:>8} {:>9} {:>8}\n",
        "运行", "站", "模型", "轮", "用时", "输入", "输出", "缓存读", "缓存写"
    );
    for r in &rows {
        let t: T4 = serde_json::from_value(r["tokens"].clone()).unwrap_or_default();
        add(
            by_model
                .entry(r["model"].as_str().unwrap_or("—").to_string())
                .or_default(),
            t,
        );
        let ms = r["ms"].as_u64().unwrap_or(0);
        text.push_str(&format!(
            "{:<26} {:<20} {:<20} {:>3} {:>6} {:>8} {:>8} {:>9} {:>8}\n",
            r["run"].as_str().unwrap_or_default(),
            r["station"].as_str().unwrap_or_default(),
            r["model"].as_str().unwrap_or_default(),
            match r["rounds"].as_u64() {
                Some(0) | None => String::new(),
                Some(n) => n.to_string(),
            },
            if ms == 0 {
                String::new()
            } else {
                format!("{}s", ms / 1000)
            },
            k(t[0]),
            k(t[1]),
            k(t[2]),
            k(t[3]),
        ));
    }
    by_model.retain(|_, t| t.iter().any(|n| *n > 0));
    text.push_str("---- 按模型（缓存命中 = 缓存读 ÷（输入 + 缓存读 + 缓存写））\n");
    for (m, t) in &by_model {
        let read = t[0] + t[2] + t[3];
        text.push_str(&format!(
            "{m:<20} 输入 {} · 输出 {} · 缓存读 {} · 缓存写 {} · 命中 {}%\n",
            k(t[0]),
            k(t[1]),
            k(t[2]),
            k(t[3]),
            (t[2] * 100).checked_div(read).unwrap_or(0),
        ));
    }
    let quota = quota(lv);
    let of = providers(lv);
    let mut in_runs: BTreeMap<String, u64> = BTreeMap::new();
    for (m, t) in &by_model {
        if let Some(p) = of.get(m) {
            *in_runs.entry(p.clone()).or_default() += billed(t);
        }
    }
    let unnamed = by_model.get(UNNAMED).map(billed).unwrap_or(0);
    text.push_str("---- 额度台账（计费口径：输入 + 缓存写 + 输出）\n");
    let mut ledger = serde_json::Map::new();
    for (p, q) in quota.as_object().into_iter().flatten() {
        let used = q["day"]["used"].as_u64().unwrap_or(0);
        let runs = in_runs.get(p).copied().unwrap_or(0);
        text.push_str(&format!(
            "{p:<20} 台账 {} · 运行里 {} · 运行之外 {}\n",
            k(used),
            k(runs),
            k(used.saturating_sub(runs))
        ));
        ledger.insert(p.clone(), json!({"used": used, "in_runs": runs}));
    }
    if unnamed > 0 {
        text.push_str(&format!(
            "（运行里另有 {} 没归到哪个模型：旁路调用）\n",
            k(unnamed)
        ));
    }
    eprintln!("{text}");
    json!({"rows": rows, "by_model": by_model, "quota": quota, "ledger": ledger})
}

/// 用例结束时：打表并追加一行进 `live-stats.jsonl`。
pub fn finish(lv: &Live, case: &str, runs: &[String], elapsed_s: u64) -> Value {
    let v = report(lv, case, runs);
    let line = json!({"case": case, "at_ms": super::now_ms(), "elapsed_s": elapsed_s,
                      "conix": super::snap::conix_commit(),
                      "by_model": v["by_model"], "ledger": v["ledger"], "quota": v["quota"],
                      "rows": v["rows"]});
    let file = Path::new(env!("CARGO_TARGET_TMPDIR")).join("live-stats.jsonl");
    use std::io::Write as _;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&file)
    {
        let _ = writeln!(f, "{line}");
    }
    v
}
