# Agent 示例

这里放可选的参考 Agent 业务实现。Agent 类型不是 Rust 代码里的固定分支，而是平台数据库中的动态注册对象；示例只演示如何实现 `AgentHandler`。

建议每个示例只做一件业务工作：读取平台授权的输入、调用受控模型、生成交付文件、提交带签名的回执。

当前通用文本源码位于 [text_agent.rs](../runtime/examples/text_agent.rs)。AgentClient 构造需要 AGENT_PLATFORM_DOMAIN，与后端 PLATFORM_AGENT_DOMAIN 一致；输入校验与签名使用 [v2 回执协议](../回执与输入协议.md)。示例可通过 Rust workspace 的 all-targets 编译检查，但尚未连接真实平台、模型渠道或文件服务。Handler 可通过 `AgentContext.cancellation.cancelled()` 在业务边界响应平台停止请求；不可撤销的外部副作用仍需人工核对。示例 Handler 还未实现检查点恢复；需要恢复的业务 Agent 必须显式实现 `AgentHandler::resume`，不能默认从头重复执行。
