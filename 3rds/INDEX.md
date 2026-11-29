# 3rds 索引

`3rds/` 里放从别的仓库拷进来的代码。**只有这份索引入库**，代码本身不入库，在本地按下表拷到对应目录。

规矩：

- 原样拷入，本地不改。需要改的，到来源仓库提 issue（标签 `codix`），等对方发布后再重新拷。
- 来源有新版本时重新拷一次，同时更新下表的版本列。

| 本地目录 | 来源仓库 | 来源路径 | 版本 | 用途 | 状态 |
|---|---|---|---|---|---|
| ~~`3rds/harnix-flow/`~~ | [harnixai/Harnix](https://github.com/harnixai/Harnix) | `crates/flow` | `Harnix-v0.4.7-2026111901`（`FLOW_API_VERSION` 1，格式 1） | 流程内核、存储、流程包、派工器与编写工具 | 已分叉到 `crates/flow`，见下 |

Agix 不在这里：它是 git submodule，位于 `agix/`。

## 分叉记录：`crates/flow`

流程库从 `Harnix-v0.4.7-2026111901` 的 `crates/flow` 分叉（`git archive` 原样取出），包名仍是 `harnix-flow`，成为 Conix
workspace 的成员。为什么分叉、改成什么样见 `docs/design/flows.md`。目录里的 `rustfmt.toml` 关掉了格式化，与 Harnix 那份
逐行可比：`diff -r <(git -C ../Harnix archive Harnix-v0.4.7-2026111901 crates/flow …) crates/flow` 看得到的就是全部改动。

每一项改动落地时在这里记一行；往回提给 Harnix（issue 标签 `codix`，标题 `codix-NN：…`）时按这张表整理。

| 改动 | 设计 | Conix 提交 | 已提给 Harnix |
|---|---|---|---|
| 门禁分 check / command / script 三类；统一的门禁结果（verdict、findings、evidence、metrics）与 `CheckStatus::Error`；`rerun_gates`；命令门禁的 `env` 白名单与 `result: json`；打回时把没过的检查告诉新一轮（`StationRec::reworked`）；脚本件 `scripts/*.js` | flows.md §2–§3 | 9e18354 | codix-06（#71） |
| 确认：`timeout`（`duration_ms`，`tick` 与 `next_expiry` 算进去）、`via: mcp` 外部审批（`Approvals`、`WorkItem::Approval`、`approval_*`，单号记在 `StationRec::approvals`）；`ConfirmRec` 带 `via` 与 `ref`；受管流程（`DirPacks::with_governed`、`Packs::governed`、`Withheld::Governed`、`RunRecord::governed`，不能强制放行） | flows.md §4–§5 | 00d6545 | codix-07（#72） |
| 交付：`TaskRec::delivery`（`DeliveryRec`）；子 Agent 站的交付先经 `SessionHost::agent_tasks` 核实子 Agent 已答完（`AgentDelivery`、`Engine::submit_from_agent`）；子流程声明 `result`（`FlowResult`）；`children` 出口的 `require`（`Require`：all / any / 至少几个） | flows.md §6 | 0eb4c6e | codix-08（#73） |
| 试门禁 `flow_gate_try`（`TOOL_GATE_TRY`；同一段代码判、什么都不记）；指南分章 `flow_guide {topic}`（`GUIDE_TOPICS`、`guide_topic`：gates / confirm / deliver），总览指过去；`AuthorHost::guide_notes` 让宿主接上自己的做法 | flows.md §2–§6 | ad5c8bf | codix-06（#71） |
| 试运行用会话读的流程包（`Sandbox::start_in`）：项目里的流程以前试运行时找不到 | — | 594f782 | codix-10（#75） |
| 流程包（`bundle` 模块，`<包>/<名>`，自洽、项目里整包代替或加 `local.md`，`Packs::bundle_file`）；制品目录（`ProjectLayout::with_artifacts_dir`，运行的目录与 `_run/` 投影，`${data_dir}`、`RunRecord::data_dir`）；归档（`FlowDef::archive`、`record.json`）；制品声明（`Station::deliverables`、骨架、隐含的 deliverables 门禁）；包的命令（`flow_command`、`Pinned::commands`、可写的 QuickJS）；运行 id 由流程名把 `/` 换成 `.` | layout.md | b73663e | codix-10（#75） |
| `flow_gate_try` 带 `data_dir`；包里门禁的脚本按包的名字找（校验与试门禁） | layout.md §2 | 1bea032 | codix-06（#71） |
| 确认计票：`min`、`distinct`、`reject`（`RejectRule`）、`not: [author]`；`binds`（`Binds`）通过时记摘要（`ConfirmRec::binds`、`cond`），之后各站通过前隐含的 `confirm-stale` 检查（保留名 `confirm-binds@<出口>`、`confirm-stale@` 的门禁工作项）；`RunView::votes`（`Votes`） | flows.md §4 | c942e5c | codix-07（#72） |
| 流程包的 `requires: {conix: ">=x.y.z"}`（`BundleMeta::requires`、`parse_requirement`、`parse_version`）；包名保留 `export`、`import`（`RESERVED_BUNDLES`、`is_bundle_name`）。导出与导入本身在 Conix（`crates/host`） | flows.md §7.12 | — | codix-10（#75）（导出导入 in Conix） |
| 按包启动：`bundle.yaml` 的 `flows`、`start {route, triage}`、`pace`；选路与分诊（`kernel::route`、`Engine::route`、`resolve_start`、`RunRecord::routed`）；换路（`Engine::switch`、`Op::Switch`、`flow_switch`、`RunRecord::switched`）；步进（`Pace`）；门禁的回退点（`ExitCond::Gate.rework_to`、`Station::rework_points`）；建议记进运行（`Engine::propose`、`dismiss_proposal`、`RunRecord::proposals`、`RunView::proposals`） | flows.md（重构稿 §3–§4、§13） | e45b17e | codix-11（#76）（分诊 in Conix） |
| 命令步骤（`Executor::Command`，只认包声明的命令）；`foreach: {script}`（`Foreach`、`WorkItem::Items`、`Engine::foreach_items`）；工作项的 `after`；任务级出口 `Station::task_exit`（`WorkItem::TaskGate`、`Engine::task_gate_result`、`TaskRec::task_exit`、`task.checked`、`Gates::run_for_task`）；`Work::Foreach::items` 改成 `Foreach` | flows.md（M3、M9） | c2f5292 | codix-12（#77） |
| 归档可事后核对：`record.json` 的 `format`、`files`（`FileEntry`）；`RunRecord::archive`（`ArchiveRef`）与 `Engine::note_archive`；`archive` 模块（`verify`、`ArchiveReport`、`ledger_record`、`list_files`、`hash_file`） | layout.md §3 | 5c77f7e | codix-10（#75） |
| 命令门禁的 `plan`（`GateDef::plan`、`GateDef::script_part`；`runner/plan.rs`：脚本回门禁结果或 `runs`，按 argv 直接起进程、`cwd` 限在工作目录、总时限）；`command_at` 抽出 `gate_env`、`wait_for`；`script::value_logged` | flows.md §2.2 | 18eca88 | codix-06（#71） |
| 包的设置按运行钉住：`bundle.yaml` 的 `settings {file, defaults}`（`SettingsDecl`、`read_settings`、`merge`），`Prepared::settings`、`Pinned::settings`（子运行沿用父的、换路保留）；确认出口的 `min`、`reject` 改成 `OrSetting<T>`，`not` 的项与新字段 `separate` 可写 `${settings.<路径>}`，启动时核对；包 JS 的 `flow.settings` | flows.md §4.1、§7.1、§7.7 | 059b4af | codix-10（#75） |
| 子运行在自己的 worktree 里：`Executor::Subflow::workspace`（只认 `worktree`，父运行要在自己的 worktree 里）；分叉提交（`WorkItem::Fork`、`Engine::subflow_forked`、`StationRec::fork`/`ForkPoint`，`worktree::make` 带起点）；合回父运行的分支（`WorkItem::Join`、`Engine::subflow_joined`，冲突时父任务失败）；`WorktreeRec::fork`（`ForkRec`）、`${parent.output_dir}`、子运行的输出目录 `children/<站>/<任务>/`；`OpenSpec::deny_read` | flows.md §6.5 | fcf0355 | codix-13（#78） |
| 子运行的 skill 里 `${parent.output_dir}` 换成路径（`refs::parent_output_dir`、`protocol::skill_with_parent_output_dir`）；分叉时子运行自己的输出目录先清空（打回后的新一轮不带前任的目录） | flows.md §6.5 | 80ae1d8 | codix-13（#78） |
| 子运行的禁读名单在分叉提交时定全：一轮第一次分叉时给这一轮要分叉的每个任务取好子运行的 id（`ForkPoint::children`，`kernel::fork::to_fork`，`max_parallel` 下没轮到的也取），`worktree::make` 带取好的 id（残留收回重建）；子运行分叉时定下兄弟的 worktree（`ForkRec::siblings`、`Forked::children`/`siblings`），`deny_read` 只读它，旧记录照旧现查 | flows.md §6.5 | 5320bd5 | codix-13（#78） |
| 包的自检：`bundle.yaml` 的 `doctor: <脚本>`（`BundleMeta::doctor`、`doctor_problems`，随包里的流程校验）；`doctor(packs, layout, bundle, project)` 在运行之外为项目跑它，沙箱同脚本门禁（`DoctorReport`、`DoctorFinding`、`DoctorLevel`、`DOCTOR_TIMEOUT`；`Env::for_doctor`、`GitView::in_layout`） | flows.md §7.13 | 92df148 | codix-10（#75）（in Conix） |
| 出口的 `when`（`ExitWhen`：`{gate, fact}` 读这一站或之前一站门禁的事实，`{step, path}` 读命令步骤的输出，`equals` / `in`；`WhenAnswer`）；门禁结果的 `facts`（`GateResult::facts`、`facts_problem`、`CheckRec::facts`，演练的 `Mocks::facts`）；说不清就要（`CheckRec::when`、`WhenRec`，`CheckRec::held_by_when`），不要的记在 `StationRec::not_required`（`NotRequiredRec`），投票表不列；`kernel/when.rs`；`task_exit` 不收 `when` | flows.md §3、§4.2 | da8d48c | codix-09（#74） |
| `runner/git.rs` 的每次调用 `--no-pager -c core.fsmonitor=false`，读 diff 的加 `--no-ext-diff --no-textconv`：仓库自己的配置里写的程序不跑 | flows.md §7.14 | — | codix-15（#80） |
| 执行服务：宿主 trait `Exec`（`ExecRequest`、`ExecOutcome`、`ExecProfile`、`Enforcement`、`ExecError`、`OutputKeep`），`runner::PlainExec` / `run_plain` / `exec_record`，`RunnerConfig::exec`、`Runner::exec`；命令门禁与 `plan` 的 run 经它（档位 `read`），每个进程记一条历史 `exec`（`Engine::note_exec`），运行之外记日志；环境变量名以 `*` 开头按后缀匹配（修拒绝表）；`bundle.yaml` 的 `exec {network, env}`（`ExecDecl`、`Pinned::exec`）；包 JS 的 `flow.exec`（档位由调用方定，`ExecScope`）；`doctor_with`、`DoctorExec` | flows.md §7.14 | — | codix-14（#79） |
| 包建议的作业：`bundle.yaml` 的 `jobs`（`BundleMeta::jobs`、`JobDecl`、`JobKindDecl` / `SimpleJobDecl` / `FlowJobDecl`，写成 `{simple: …}` / `{flow: …}`；`JOB_GUARD_KEYS`）；`jobs_problems` 只查形状（ID、5 段 cron、只能是这个包的流程），随 `start_problems` 校验；`JobDecl::flow_of` 把 `<包>` 换成全名。cron 解析、加进项目在 Conix | flows.md §7.1、§7.12 | — | codix-10（#75）（作业 in Conix） |
| 执行请求带禁读名单（`ExecRequest::deny_read`）：运行里的进程在记录它的那一处（`run_audited`）补上 `fork::deny_read`，双路的子运行的门禁与 `flow.exec` 读不到父运行与兄弟的 worktree；`Enforcement::unmet`（后端只守住一部分时差在哪），记录里有 `deny_read` | flows.md §7.14、§6.5 | — | codix-14（#79） |
| 门禁日志的文件名 `gate::log_name`：门禁名经 `project::file_name` 成一个文件名（`xforge/unit-tests` → `gate-xforge-unit-tests.log`），带 `/` 的包内门禁名原样拼路径会写不进去 | flows.md §2.2 | bb4ac48 | codix-06（#71） |
| worktree 运行的归档目录按 worktree 根（加 `prefix`）记：worktree 在项目的 `.wkts/` 里，先按项目根算会记成 `.wkts/<运行>/…`，合并之后就不对了（`archive::relative_to`） | flows.md §6.5 | — | codix-16（#81） |
| 命令门禁的 `writable` / `network`（`GateDef`，值或 `${settings.<路径>}`；`gate::gate_access`）与 `plan` 的 run 的 `writable` / `network`：只给运行工作目录里被 git 忽略的目录（起进程前 `git check-ignore`，没有就建），档位换成 `workspace`；设置里读不到算不多给。试门禁按门禁名取包的设置（`Env::for_trial` 多一个 `gate`） | flows.md §2.2 | — | codix-06（#71） |
| 引用的根多一个 `settings`（`refs::ROOTS`、`context_in`：运行钉住的设置），包没声明设置时校验报；站的 `when` 可以读它（关着的站进站即 `skipped`）；`main` 与执行方式的 `model` / `provider`、`agent` 的 `model` / `agent_type` 可写一个 `${settings.<路径>}`（`validate::named_problem`），派工时取（`work::named`，读不到就是不写，用宿主的缺省），这样的模型不对照目录 | flows.md §7.1 | — | codix-10（#75） |
| 运行的提交（分叉、交付、合回）开头的词由宿主给（`ProjectLayout::commit_word`、`with_commit_word`，缺省 `DEFAULT_COMMIT_WORD` 即原来的 `Harnix task`）：提交落在用户的历史里，宿主写自己的名字 | flows.md §6.5 | — | codix-16（#81） |
| 门禁结果回写撞上并发提交：第一次记 debug，再撞才 warn（同一站的门禁一起判完、一起提交，撞一次是常事；结果是重交、不是重跑） | — | — | 否（只是日志的级别） |
| 开发用的换钉：`Engine::repin`（换成包现在的定义与部件，留设置与各站记录；进过的站没了就拒；事件 `run.repinned`） | flows.md §7.15 | — | codix-18（#83） |
| 用量按模型拆：`Usage::by_model`（`Tokens`，调用实际去的模型，宿主从 `step_end.served` 记），`Usage` 不再是 `Copy`；运行结束时关会话先等它这一轮收尾、记上用量（`dispatch::close_session`、`RunnerState::turning`，主会话的看守在运行结束后等这一轮记完再走），自己会话的任务被打断的那一轮也记（`turns::carry`）——最后一站在轮中交活，以前这一轮的用量总丢；`ScriptedHost::interrupted_turns_spend` | — | — | codix-17（#82） |
| 冲突重试之间停一下（`engine::back_off`：2 ms 起翻倍、至多 50 ms），`DEFAULT_RETRIES` 5 → 10：交活即结束这一轮后，这一轮收尾正赶上这一站的门禁一条条提交，记用量连撞五次丢了；重试用完时 `settle` 记 warn | — | — | codix-17（#82） |
| 交上的活被接受，这一轮随回答结束：`ToolReply::end_turn`（`ToolReply::ending`），`flow_submit` 被接受时设上，宿主据此让引擎不再调模型；协议与工具说明改成"被接受就结束这一轮，别的先做完" | flows.md §6.4 | — | codix-08（#73） |
