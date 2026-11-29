//! Agix 的帧（Hub 分出来的那一路，`Tapped`）→ 派工器的 `Frame`。派工器只读这几样：一轮的开始
//! （带起它的那句话）、工具调用与结果、权限问句、子 Agent 的起止、一轮怎么结束的。

use std::collections::{BTreeMap, HashMap, HashSet};

use harnix_flow::runner::{Frame, TurnEnd};
use harnix_flow::{Tokens, Usage};
use serde_json::Value;

use crate::hub::Tapped;

#[derive(Default)]
pub(crate) struct Translator {
    /// 见过开始的轮：`run_turn` 还没开始就失败的那一轮，先补一个开始，派工器才认得它。
    started: HashSet<String>,
    agents: HashSet<String>,
    /// 一轮里各次调用实际去的模型（`step_end.served`，主会话的与子 Agent 的）各花了多少：`turn_complete` 的
    /// 用量只有合计，一站的主会话在 Claude 上、它派的子 Agent 在 DeepSeek 上时，合计记到谁名下都不对。
    served: HashMap<String, Spent>,
    /// 最近开始的那一轮：子 Agent 的帧不一定带 `turn_id`，主会话一次只跑一轮，记到它上面。
    current: Option<String>,
    /// 这个会话自己、它的子 Agent 最近一次调用去的模型，跨轮记着：一轮头一次调用就被打断时，它那一轮里
    /// 一条 `step_end` 也没有。
    last: [Option<String>; 2],
}

/// 一轮里见到的调用：按模型分的，以及自己的（0）、子 Agent 的（1）各合计多少，好跟 `usage_breakdown` 对。
#[derive(Default)]
struct Spent {
    by_model: BTreeMap<String, Tokens>,
    seen: [Tokens; 2],
}

impl Translator {
    pub(crate) fn translate(&mut self, t: Tapped) -> Vec<Frame> {
        match t {
            Tapped::Failed {
                turn,
                text,
                kind,
                retryable,
                message,
            } => {
                let mut out = vec![];
                self.served.remove(&turn);
                if !self.started.remove(&turn) {
                    out.push(Frame::TurnStarted {
                        turn: turn.clone(),
                        text: text.unwrap_or_default(),
                    });
                }
                out.push(Frame::TurnSettled {
                    turn,
                    end: TurnEnd::Error {
                        retryable,
                        kind,
                        message,
                    },
                    output: None,
                    usage: None,
                });
                out
            }
            Tapped::Event { turn, event, text } => {
                self.event(turn.unwrap_or_default(), &event, text)
            }
        }
    }

    fn event(&mut self, turn: String, ev: &Value, text: Option<String>) -> Vec<Frame> {
        let kind = ev.get("kind").and_then(Value::as_str);
        let (inner, agent) = match kind {
            Some("subagent_progress") => {
                let Some(id) = ev.get("agent_session_id").and_then(Value::as_str) else {
                    return vec![];
                };
                (
                    ev.get("event").unwrap_or(&Value::Null),
                    Some(id.to_string()),
                )
            }
            _ => (ev, None),
        };
        let mut out = vec![];
        if let Some(a) = &agent
            && self.agents.insert(a.clone())
        {
            out.push(Frame::AgentStarted {
                turn: turn.clone(),
                call: str_of(ev, "parent_tool_use_id"),
                agent: a.clone(),
                agent_type: str_of(ev, "agent_type"),
            });
        }
        match inner.get("kind").and_then(Value::as_str) {
            Some("step_end") => {
                if let Some(model) = inner.pointer("/served/model").and_then(Value::as_str) {
                    let at = match (turn.is_empty(), &self.current) {
                        (true, Some(c)) => c.clone(),
                        _ => turn,
                    };
                    let u = Tokens::of(inner.get("usage").unwrap_or(&Value::Null));
                    let who = usize::from(agent.is_some());
                    let s = self.served.entry(at).or_default();
                    s.by_model.entry(model.to_string()).or_default().add(&u);
                    s.seen[who].add(&u);
                    self.last[who] = Some(model.to_string());
                }
            }
            Some("turn_start") if agent.is_none() => {
                self.current = Some(turn.clone());
                self.started.insert(turn.clone());
                out.push(Frame::TurnStarted {
                    turn,
                    text: text.unwrap_or_default(),
                });
            }
            Some("tool_use") => {
                if let Some(call) = str_of(inner, "id") {
                    out.push(Frame::ToolCall {
                        turn,
                        call,
                        tool: str_of(inner, "name").unwrap_or_default(),
                        input: inner.get("input").cloned().unwrap_or(Value::Null),
                        agent,
                    });
                }
            }
            Some("tool_result") => {
                if let Some(call) = str_of(inner, "id").or_else(|| str_of(inner, "tool_use_id")) {
                    out.push(Frame::ToolResult { turn, call, agent });
                }
            }
            // 只有权限问句归派工器答；要话的（模型的提问、MCP 的）是人的。
            Some("prompt")
                if inner
                    .get("prompt_type")
                    .and_then(Value::as_str)
                    .is_none_or(|t| t == "permission") =>
            {
                if let Some(ask) = str_of(inner, "prompt_id") {
                    out.push(Frame::Asked {
                        turn,
                        ask,
                        call: str_of(inner, "tool_use_id"),
                        tool: str_of(inner, "tool_name").unwrap_or_default(),
                        paths: inner
                            .get("paths")
                            .and_then(Value::as_array)
                            .map(|a| {
                                a.iter()
                                    .filter_map(|p| p.as_str().map(String::from))
                                    .collect()
                            })
                            .unwrap_or_default(),
                        agent,
                    });
                }
            }
            Some("turn_complete") => match agent {
                Some(agent) => out.push(Frame::AgentEnded {
                    turn,
                    agent,
                    ok: true,
                }),
                None => {
                    self.started.remove(&turn);
                    let by_model = self.split(&turn, inner.get("usage_breakdown"));
                    out.push(Frame::TurnSettled {
                        turn,
                        end: match inner.get("stop_reason").and_then(Value::as_str) {
                            Some("cancelled") => TurnEnd::Interrupted,
                            _ => TurnEnd::Done,
                        },
                        output: inner
                            .get("structured_output")
                            .filter(|v| !v.is_null())
                            .cloned(),
                        usage: inner.get("usage").filter(|u| u.is_object()).map(|u| Usage {
                            by_model,
                            ..Usage::of_turn(u)
                        }),
                    });
                }
            },
            Some("error") => match agent {
                Some(agent) => out.push(Frame::AgentEnded {
                    turn,
                    agent,
                    ok: false,
                }),
                None => {
                    self.started.remove(&turn);
                    self.served.remove(&turn);
                    out.push(Frame::TurnSettled {
                        turn,
                        end: TurnEnd::Error {
                            retryable: inner
                                .get("retryable")
                                .and_then(Value::as_bool)
                                .unwrap_or(true),
                            kind: str_of(inner, "code").unwrap_or_else(|| "error".into()),
                            message: str_of(inner, "message").unwrap_or_default(),
                        },
                        output: None,
                        usage: None,
                    });
                }
            },
            _ => {}
        }
        out
    }

    /// 这一轮按模型分的用量。`step_end` 漏掉的调用也补上：运行到头时流程打断最后一站的会话，那时 Agent
    /// 交完活正发出下一次调用，服务商已经按整段提示词计了费，调用被打断就没有 `step_end`，用量却在合计里。
    /// 自己的、子 Agent 的各按 `usage_breakdown` 对一次，差的记到它最近去的模型上——同一个会话的调用走的
    /// 是同一条路由。附带调用（压缩、记忆、网页）不知道去了哪个模型，不拆。
    fn split(&mut self, turn: &str, breakdown: Option<&Value>) -> BTreeMap<String, Tokens> {
        let mut s = self.served.remove(turn).unwrap_or_default();
        for (who, key) in ["own", "delegates"].into_iter().enumerate() {
            let (Some(all), Some(model)) = (breakdown.and_then(|b| b.get(key)), &self.last[who])
            else {
                continue;
            };
            let gap = less(&Tokens::of(all), &s.seen[who]);
            if gap != Tokens::default() {
                s.by_model.entry(model.clone()).or_default().add(&gap);
            }
        }
        s.by_model
    }
}

fn less(a: &Tokens, b: &Tokens) -> Tokens {
    Tokens {
        input_tokens: a.input_tokens.saturating_sub(b.input_tokens),
        output_tokens: a.output_tokens.saturating_sub(b.output_tokens),
        cache_read_input_tokens: a
            .cache_read_input_tokens
            .saturating_sub(b.cache_read_input_tokens),
        cache_creation_input_tokens: a
            .cache_creation_input_tokens
            .saturating_sub(b.cache_creation_input_tokens),
    }
}

fn str_of(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(Value::as_str).map(String::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ev(turn: &str, event: Value) -> Tapped {
        Tapped::Event {
            turn: Some(turn.into()),
            event,
            text: None,
        }
    }

    #[test]
    fn agix_frames_become_the_runners_and_every_turn_settles_once() {
        let mut t = Translator::default();
        assert_eq!(
            t.translate(Tapped::Event {
                turn: Some("t1".into()),
                event: json!({"kind": "turn_start"}),
                text: Some("做这一站".into()),
            }),
            [Frame::TurnStarted {
                turn: "t1".into(),
                text: "做这一站".into()
            }]
        );
        assert_eq!(
            t.translate(ev(
                "t1",
                json!({"kind": "tool_use", "id": "c1", "name": "Write", "input": {"file_path": "a"}})
            )),
            [Frame::ToolCall {
                turn: "t1".into(),
                call: "c1".into(),
                tool: "Write".into(),
                input: json!({"file_path": "a"}),
                agent: None
            }]
        );
        assert_eq!(
            t.translate(ev(
                "t1",
                json!({"kind": "prompt", "prompt_type": "permission", "prompt_id": "p1",
                       "tool_name": "Write", "tool_use_id": "c1", "paths": ["/p/a"], "message": "m"})
            )),
            [Frame::Asked {
                turn: "t1".into(),
                ask: "p1".into(),
                call: Some("c1".into()),
                tool: "Write".into(),
                paths: vec!["/p/a".into()],
                agent: None
            }]
        );
        assert!(
            t.translate(ev(
                "t1",
                json!({"kind": "prompt", "prompt_type": "question", "prompt_id": "q", "tool_use_id": "q"})
            ))
            .is_empty(),
            "要话的问句是人的"
        );
        assert_eq!(
            t.translate(ev(
                "t1",
                json!({"kind": "tool_result", "id": "c1", "name": "Write"})
            )),
            [Frame::ToolResult {
                turn: "t1".into(),
                call: "c1".into(),
                agent: None
            }]
        );
        let sub = |e: Value| {
            json!({"kind": "subagent_progress", "agent_session_id": "a1", "agent_type": "general",
                   "parent_tool_use_id": "c2", "event": e})
        };
        let f = t.translate(ev(
            "t1",
            sub(json!({"kind": "tool_use", "id": "c9", "name": "Bash", "input": {}})),
        ));
        assert!(
            matches!(&f[0], Frame::AgentStarted { agent, call, .. } if agent == "a1" && call.as_deref() == Some("c2"))
        );
        assert!(matches!(&f[1], Frame::ToolCall { agent: Some(a), .. } if a == "a1"));
        assert_eq!(
            t.translate(ev("t1", sub(json!({"kind": "turn_complete"})))),
            [Frame::AgentEnded {
                turn: "t1".into(),
                agent: "a1".into(),
                ok: true
            }]
        );
        let f = t.translate(ev(
            "t1",
            json!({"kind": "turn_complete", "stop_reason": "end_turn",
                   "usage": {"input_tokens": 3, "output_tokens": 2}, "structured_output": {"n": 1}}),
        ));
        assert!(
            matches!(&f[..], [Frame::TurnSettled { end: TurnEnd::Done, output: Some(_), usage: Some(u), .. }] if u.output_tokens == 2)
        );
        let f = t.translate(ev(
            "t2",
            json!({"kind": "turn_complete", "stop_reason": "cancelled"}),
        ));
        assert!(matches!(
            &f[..],
            [Frame::TurnSettled {
                end: TurnEnd::Interrupted,
                ..
            }]
        ));
    }

    #[test]
    fn a_turns_usage_is_split_by_the_model_each_call_went_to() {
        let mut t = Translator::default();
        t.translate(ev("t1", json!({"kind": "turn_start"})));
        let step = |model: &str, input: u64| {
            json!({"kind": "step_end", "usage": {"input_tokens": input, "output_tokens": 1, "cache_read_input_tokens": 10},
                   "served": {"provider": "p", "model": model}})
        };
        t.translate(ev("t1", step("claude-x", 5)));
        // 子 Agent 的帧不带轮：记到正在跑的这一轮。
        t.translate(Tapped::Event {
            turn: None,
            event: json!({"kind": "subagent_progress", "agent_session_id": "a1", "event": step("ds-x", 7)}),
            text: None,
        });
        t.translate(ev("t1", step("ds-x", 3)));
        // 没经路由的调用不知道去了哪：不归到谁名下，算在合计里。
        t.translate(ev(
            "t1",
            json!({"kind": "step_end", "usage": {"input_tokens": 100}}),
        ));
        let f = t.translate(ev(
            "t1",
            json!({"kind": "turn_complete", "stop_reason": "end_turn", "usage": {"input_tokens": 200, "output_tokens": 9}}),
        ));
        let [Frame::TurnSettled { usage: Some(u), .. }] = &f[..] else {
            panic!("{f:?}")
        };
        assert_eq!(u.input_tokens, 200);
        assert_eq!(u.by_model.len(), 2);
        assert_eq!(u.by_model["claude-x"].input_tokens, 5);
        assert_eq!(
            (
                u.by_model["ds-x"].input_tokens,
                u.by_model["ds-x"].cache_read_input_tokens
            ),
            (10, 20)
        );
        // 下一轮从零记。
        t.translate(ev("t2", json!({"kind": "turn_start"})));
        let f = t.translate(ev(
            "t2",
            json!({"kind": "turn_complete", "usage": {"input_tokens": 1}}),
        ));
        assert!(
            matches!(&f[..], [Frame::TurnSettled { usage: Some(u), .. }] if u.by_model.is_empty())
        );
    }

    #[test]
    fn a_call_cut_off_by_an_interrupt_is_counted_on_the_model_it_went_to() {
        let mut t = Translator::default();
        let step = |model: &str, input: u64| {
            json!({"kind": "step_end", "usage": {"input_tokens": input, "output_tokens": 1},
                   "served": {"provider": "p", "model": model}})
        };
        let sub = |e: Value| Tapped::Event {
            turn: None,
            event: json!({"kind": "subagent_progress", "agent_session_id": "a1", "event": e}),
            text: None,
        };
        t.translate(ev("t1", json!({"kind": "turn_start"})));
        t.translate(ev("t1", step("claude-x", 5)));
        t.translate(sub(step("ds-x", 7)));
        // 打断时自己的、子 Agent 的各有一次调用没有 step_end；附带调用本来就没有。
        let f = t.translate(ev(
            "t1",
            json!({"kind": "turn_complete", "stop_reason": "cancelled",
                   "usage": {"input_tokens": 145, "output_tokens": 2, "cache_creation_input_tokens": 35},
                   "usage_breakdown": {
                       "own": {"input_tokens": 25, "output_tokens": 1, "cache_creation_input_tokens": 35},
                       "side": {"input_tokens": 100, "output_tokens": 0},
                       "delegates": {"input_tokens": 20, "output_tokens": 1}}}),
        ));
        let [Frame::TurnSettled { usage: Some(u), .. }] = &f[..] else {
            panic!("{f:?}")
        };
        let c = u.by_model["claude-x"];
        assert_eq!(
            (
                c.input_tokens,
                c.output_tokens,
                c.cache_creation_input_tokens
            ),
            (25, 1, 35)
        );
        assert_eq!(u.by_model["ds-x"].input_tokens, 20);
        // 附带调用那 100 不拆，留给合计。
        let split: u64 = u.by_model.values().map(|t| t.input_tokens).sum();
        assert_eq!(u.input_tokens - split, 100);
        // 下一轮头一次调用就被打断：没有 step_end，记到这个会话上次去的模型。
        t.translate(ev("t2", json!({"kind": "turn_start"})));
        let f = t.translate(ev(
            "t2",
            json!({"kind": "turn_complete", "stop_reason": "cancelled", "usage": {"input_tokens": 9},
                   "usage_breakdown": {"own": {"input_tokens": 9, "output_tokens": 0},
                       "side": {"input_tokens": 0, "output_tokens": 0},
                       "delegates": {"input_tokens": 0, "output_tokens": 0}}}),
        ));
        let [Frame::TurnSettled { usage: Some(u), .. }] = &f[..] else {
            panic!("{f:?}")
        };
        assert_eq!(u.by_model.len(), 1);
        assert_eq!(u.by_model["claude-x"].input_tokens, 9);
    }

    #[test]
    fn a_turn_that_failed_before_starting_still_starts_then_settles() {
        let mut t = Translator::default();
        let f = t.translate(Tapped::Failed {
            turn: "t9".into(),
            text: Some("做".into()),
            kind: "no_credentials".into(),
            retryable: false,
            message: "none".into(),
        });
        assert!(matches!(&f[0], Frame::TurnStarted { text, .. } if text == "做"));
        assert!(matches!(
            &f[1],
            Frame::TurnSettled {
                end: TurnEnd::Error {
                    retryable: false,
                    ..
                },
                ..
            }
        ));
        // 开始过的不再补开始。
        t.translate(ev("t3", json!({"kind": "turn_start"})));
        let f = t.translate(Tapped::Failed {
            turn: "t3".into(),
            text: None,
            kind: "x".into(),
            retryable: true,
            message: String::new(),
        });
        assert_eq!(f.len(), 1);
    }
}
