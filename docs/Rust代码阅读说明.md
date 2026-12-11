# Rust 代码阅读说明

来源：2026-12-12 用户要求所有 Rust 代码补充行间业务注释。当前检查结果统一记录在 [实现状态](实现状态.md)，返回 [项目入口](../README.md)。

注释直接放在业务判断、数据写入和失败处理旁，解释操作者、前提、状态变化与恢复方式。类型字段已有说明的继续保留；简单导入、括号和显然的赋值不逐行复述。注释描述当前实现，不把设计目标写成已经验证的能力。

| 模块 | 阅读入口 | 重点 | 本轮进度 |
|---|---|---|---|
| 独立文件服务，12 个 Rust 文件 | [上传和落盘](../file-server/src/storage.rs)、[HTTP 与分享](../file-server/src/http.rs)、[备份恢复](../file-server/src/backup.rs) | 偏移、磁盘与数据库提交顺序、配额、权限消费、引用保护、删除恢复 | 已补 120 条业务注释；26 项测试通过 |
| Anchor 合约，66 个 Rust 文件 | [源码导航](../smart-contract/源码导航.md) | 角色、资金状态机、争议窗口、已批准权益、升级延迟 | 已审阅 66 文件，42 文件新增 73 条行间注释；静态格式检查通过，构建与测试留给虚拟机 |
| Agent SDK 与运行时，23 个 Rust 文件 | [SDK](../agent/sdk/src/lib.rs)、[运行时](../agent/runtime/src/lib.rs) | 执行身份、租约、模型选择、检查点、工具权限、回执与恢复 | 已审阅 23 文件，22 文件新增 92 条注释；SDK 6 项、运行时 24 项测试通过 |
| 后端，85 个 Rust 文件 | [服务协调](../backend/src/service.rs)、[HTTP](../backend/src/http.rs) | 用户权限、任务与预算、模型渠道、调度、交付、资金核验 | 已检查 85 文件，81 文件新增 291 条注释；全工作区 117 项测试通过，Clippy 与格式检查通过 |

合约建议按“lib 指令入口 → instructions 同名功能 → contexts 账户约束 → state 状态方法 → token_transfer 实际出款”阅读。批准与裁决先登记权益，领取和退款才发生转账；状态方法不能单独被理解为转账已经完成。类型字段和账户约束已有的逐字段说明保留，纯模块声明不重复堆同义注释。

文件服务建议按“创建会话 → 查询偏移 → 追加分片 → 校验完成 → 签发分享授权 → 读取或下载”阅读。删除另走“检查保留期和引用 → 停止访问 → 登记清理任务 → 物理删除”，备份另走“独占实例 → 一致性快照 → 对象清单校验 → 新目录恢复 → 发布完成标记”。

本轮仅增加独立注释行。逐文件去除独立注释和空行后，与本轮起点提交中的业务源码逐行比较；格式检查和已有测试用于补充核验。该比较不能替代 Anchor 虚拟机验收，也不扩大此前数据库、供应商或链上操作的验收范围。

## 后端按业务顺序阅读

1. [钱包登录](../backend/src/wallet_login.rs)和[认证](../backend/src/auth.rs)：钱包签登录消息，服务端签发会话；请求中的自填身份不能替代认证。
2. [任务权限](../backend/src/permissions.rs)和[组织](../backend/src/organizations.rs)：事务内复核用户、会话与成员角色，撤权后旧页面不能继续操作。
3. [任务](../backend/src/service/tasks.rs)、[约定版本](../backend/src/agreement.rs)、[调度](../backend/src/scheduler.rs)：需求与计划冻结成版本；资助、依赖、能力和并发门都满足后才生成新执行。
4. [规划](../backend/src/planning/mod.rs)、[模型入口](../backend/src/models.rs)、[费用核对](../backend/src/models/reconciliation.rs)：先登记意图和预留，再请求供应商；未知不重发，收到文本不等于费用已核实。
5. [回执](../backend/src/service/callbacks.rs)、[执行恢复](../backend/src/execution.rs)、[验收](../backend/src/review.rs)：固定输入、版本与签名；过期保留 Unknown，人工核对后才开新代次。
6. [文件代理续传](../backend/src/file_client/upload.rs)和[任务文件](../backend/src/task_files.rs)：以服务端偏移和原内容摘要续传；上传后再次复核任务资格。
7. [资金绑定](../backend/src/settlement/mod.rs)、[账户核验](../backend/src/settlement/accounts.rs)、[交易](../backend/src/settlement/transactions.rs)：固定条款与钱包消息，签名先保存后广播，以 finalized 交易与账户证据核对结果。

注释优先放在改变业务意义的分支旁。例如 Unknown 表示无法证明没有副作用；Approved 表示未领权益；Claimed 才计为已领。它们不是可随意替换的页面文字。

后端其余四个文件为已有充分解释的预算入口、配置、纯模块导出与预算测试模块索引，未重复增加注释。测试中的新增说明标明故障注入、实际观测值和证据范围；标为 ignored 的数据库、供应商专项不会被常规测试自动运行。
