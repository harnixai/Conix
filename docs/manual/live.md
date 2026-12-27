# Conix LIVE 分级测试

从仓库根目录运行。需要 Python 3.10+、Rust、Git、可用的本机 Unix socket 和已检出的 AGIX 子模块。项目版本沿用 0.1.13。

| 命令 | 用途 |
| --- | --- |
| `scripts/live.sh doctor` | 检查环境、受限命令能力、GPT 同会话回忆和 Flash 的实际流式调用 |
| `scripts/live.sh l0` | 隔离真实实例的本地回归，不需要模型凭据，每次实跑 |
| `scripts/live.sh daily` 或 `l1` | 约 1K LOC 的 A 项目、快速流程、日常真实端口与界面测试 |
| `scripts/live.sh full` 或 `l2` | 单独启用约 6K LOC 的 B 项目，复用共同的快速组，补跑其余原生套件 |
| `scripts/live.sh scenario` 或 `l3` | Demo、插件、终端及业务场景，按可用服务区分已测和跳过 |
| `scripts/live.sh stress` 或 `l4` | 宿主出口队列反复饱和、越界拒绝、顺序检查。默认 1,800 秒，短测可设置 LIVE_PRESSURE_SECONDS=30 |
| `scripts/live.sh report` | 只读展示各组最近一份结果 |

原有 `scripts/live.sh local`、`scripts/live.sh live_jobs`、`scripts/live.sh tty` 和无参数入口仍可用，按原始 Rust 用例选择运行。分级命令另做环境判断和快照复用。L4 检查独立队列，整机长期内存需要单独观测。

## 模型

分级运行的原生 Conix 验证固定从 `~/.deepseek` 读取 Anthropic 兼容配置。需要 ANTHROPIC_AUTH_TOKEN、ANTHROPIC_BASE_URL 和 ANTHROPIC_MODEL，地址为 https://api.deepseek.com/anthropic。模型及所有模型别名只能是 `deepseek-flash`。脚本只解析键值，不执行配置文件。报告与项目快照不保存密钥。

规划和审查优先选择本机 Codex CLI 的 `gpt-6.3-astra`。每次在隔离目录启动只读会话，用 JSON 事件中的 thread_id 执行 `codex exec resume`，第二轮须回忆随机标记。禁止用最近会话。一次执行内沿用同一条线程。跨次恢复在新线程里提供已验证的需求摘要与候选配置，避免把旧线程后续讨论带入重跑。探测失败时使用固定验收规则和 Flash 独立审查，报告保留阻塞信息。GPT 的外部审查无法替代 AGIX 内部的双服务路由测试。

## 项目与验收

A/B 使用临时订单项目，行数包括生成的回归测试。A 包含库存、下单、重复下单回滚、超卖拒绝、取消和幂等检查。B 增加批处理 API、旧表迁移、重开数据库及账本核对。模型读取项目并提出 JSON 策略变更，驱动只允许修改目标字段。测试代码由本地模板生成。日常另跑真实会话、作业、异常恢复、流程预览和历史、插件、TUI 与伪终端。xforge 的 Quick、Solid、Major 和 xreport 的完整路径在日常组使用离线驱动，便于快速验证流程定义，跨服务模型表现仍需单独验收。

## 快照、续跑和结果

生成、规划、变更、验收、审查、归档各有一份快照。生成和归档快照包括项目内容，中间阶段通过前置摘要引用产物。重新运行同一命令即可。每次重新生成可信模板核对输入，避免执行缓存里的外部代码。依赖变动只让依赖它的阶段失效。原生套件以测试组为单位保存结果。独立组按命令和输入复用。修改运行器、公共驱动等共享输入时会保守扩大重测范围。长流程的运行现场另见 [测试设计 §8.2](../design/testing.md)。

快照位于 `target/tmp/live-v2/cache/`，最近报告位于 `target/tmp/live-v2/reports/<组>/result.json` 和 `result.md`。添加 `--refresh` 强制重跑，适用于服务端模型、账户、凭据、网络或其他本地摘要不能反映的变化。并发执行使用文件锁串行化。每个测试组受独立超时控制。可用用量按组记录，缺少定价时不推算费用。

- PASS 表示本次检查成功。CACHED 表示命中上次成功的快照。
- FAIL 表示断言失败，ERROR 表示执行器或环境异常。两者都不缓存。
- SKIP 标明缺少第二服务等前提。BLOCKED 标明受环境阻塞。存在未解决的阻塞时不能视为完整验收。
- 必需阶段失败或被阻塞时返回非零。GPT 探测失败且可回退时，日常命令继续执行，doctor 仍返回非零。

报告中 passed 统计 Rust 测试进程返回的通过次数。流程一致性用例会另起子进程，父子各报告一次成功，按业务场景统计时合并为一项。不同组的重叠用例和 CACHED 项也不累加。
