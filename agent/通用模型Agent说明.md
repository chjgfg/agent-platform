# 通用模型 Agent

日期：2026-12-12。返回 [智能体模块方案](智能体模块方案.md)、[检查点恢复说明](检查点恢复说明.md) 和 [实现状态](../docs/实现状态.md)。本文件说明生产 Handler 的运行和恢复规则；实际检查结果统一在实现状态登记。

同一个 ModelAgent 可以运行数据库中注册的多个角色。目标、交付要求、输入文件、工具权限由平台冻结下发；模型 URL、供应商 Key 和候选选择由后端管理。给研究、报告等角色分别注册身份和策略即可，不需要为角色名称增加 Rust 分支。真正新增工具实现时才增加源码文件，并同步数据库 Agent 版本的授权定义。

## 源码分工

| 文件 | 业务职责 |
|---|---|
| [mod.rs](runtime/src/model_agent/mod.rs) | AgentHandler 的首次执行和恢复入口 |
| [prompt.rs](runtime/src/model_agent/prompt.rs) | 按冻结目标、返工要求和已核对摘要的 UTF-8 文件生成提示 |
| [progress.rs](runtime/src/model_agent/progress.rs) | 带版本的检查点类型与逐轮用量 |
| [model_step.rs](runtime/src/model_agent/model_step.rs) | 保存请求 ID、调用平台代理、保存模型回包 |
| [tool_step.rs](runtime/src/model_agent/tool_step.rs) | 逐项保存工具开始和完成，复用正式 SDK 权限门 |
| [deliver.rs](runtime/src/model_agent/deliver.rs) | 使用已保存的正文上传交付报告 |
| [validation.rs](runtime/src/model_agent/validation.rs) | 工具 ID 防重与恢复游标核对 |
| [run.rs](runtime/src/model_agent/run.rs) | 根据已保存阶段推进下一步 |
| [text_agent.rs](runtime/examples/text_agent.rs) | 从进程环境读取身份、签名种子和账本路径，启动生产 Handler |
| [word_count.rs](runtime/examples/support/word_count.rs) | 独立的只读示例工具 |

入口不包含模型供应商适配、文件存储实现和数据库直连；这些能力通过 AgentContext 提供。AgentRuntime 负责轮询、心跳、签名和回执发件箱，ModelAgent 负责可恢复的模型业务。

## 按阶段恢复

| 最后成功保存的阶段 | 后续行为 |
|---|---|
| ready | 生成本轮请求 ID，先保存 model_started，再发送请求 |
| model_started | 请求可能已经计费，停止并保留原 ID 等待核对，不自动重发 |
| model_returned | 使用已经保存的模型回包继续处理，不重新请求供应商 |
| tools_ready | 根据 next 游标继续尚未开始的工具；已完成结果必须与游标一致 |
| tool_started | 工具可能已产生外部效果，停止并等待核对，不自动执行第二次 |
| output_ready | 直接上传已保存的文本，不调用模型或工具 |

每轮请求 ID 由当前执行输入摘要和轮数派生。开始请求前、收到回包后、开始单项工具前、完成单项工具后分别保存进度；写入失败时保留上一次成功保存的阶段。运行时收到 ExecutionUncertain 后将执行记为 uncertain，不生成 Failed 回执。

人工恢复仍通过平台 retry 创建新 execution_id 和 attempt，再由运行时按业务摘要找到旧检查点。schema_version 不支持、输入变化、检查点结构损坏或游标不匹配时都停止，不会从头执行业务。通用 Handler 采用版本 1 的检查点；这不保证任意未来代码版本都兼容。

外部结果不确定时没有通用的自动解锁接口。需要核对模型账本或具体工具的外部事实，再制定恢复办法；当前不会凭人工 retry 就重发 model_started 或 tool_started。代价是保留待核对执行和并发额度，避免猜测已经发生的费用或副作用。

## 权限、容量和费用

模型只接触任务提示和获批工具定义。模型返回工具名后，Handler 核对它属于本地实现与任务授权的交集；SDK 在执行前再次核对权限等级、完全一致的 schema、参数和输出大小。同批次及跨轮的重复调用 ID 都拒绝。权限不是系统沙箱，具体外部写入工具仍须自行实现最小权限与幂等。

当前处理小型 UTF-8 文本：提示总长上限 128 KiB，模型正文上限 128 KiB，最多六轮，每轮最多八项工具。SDK 单项工具参数上限 64 KiB、结果上限 256 KiB，正式检查点总上限 1 MiB；多轮结果累积可能先触及检查点上限并进入待核对。字节上限不等于精确 tokenizer 上下文门。

逐轮累计 input_tokens/output_tokens；缺任一轮计数则最终 usage_status 为 unknown，不补零。已知计数也保持 pending_reconciliation，estimated_cost 留空，由后端模型调用账本另行核对实际费用；不把预算预留当成供应商实际账单。

检查点不主动写入模型访问令牌、平台令牌、文件授权 URL、供应商 Key 或签名种子。正式写入器拒绝常见秘密字段名；它不能自动识别用户在任意文本中主动粘贴的所有秘密，因此输入仍须遵守任务隐私规则。

上传通过正式 SDK，使用同执行、同文件名和同内容派生的稳定幂等键。新执行代次会产生属于新执行的文件记录，可能保留旧文件；这不代表跨代次只存一次或外部副作用恰好执行一次。

## 检查入口

本机 HTTP 与真实落盘账本专项：

    cargo test -p platform-agent-runtime --lib -- --nocapture

[测试目录](runtime/src/model_agent/tests/mod.rs) 覆盖模型→工具→模型→上传、用量累计、未知用量、六轮上限、取消、请求无响应、工具后落盘失败、回包复用、只恢复上传、游标续跑和非法恢复输入。HTTP 响应由明确夹具产生，不代表 AMD 工具调用能力验收。

真实 AMD 双 Agent 专项：

    cargo test -p platform-backend --test platform_files agent_live_delivery -- --ignored --nocapture

[专项源码](../backend/tests/agent_collaboration/live_delivery/mod.rs) 通过生产运行时和 Handler 生成公开文本、保存文件、下发给依赖 Agent，再提交签名回执并验收。中间重启独立后端。它会产生两次真实文本请求，默认忽略；需显式配置本机数据库和已授权的 AMD 来源，密钥只在内存或子进程环境传递。资金事实仍是标记清楚的隔离夹具，不代表真实链上结算。
