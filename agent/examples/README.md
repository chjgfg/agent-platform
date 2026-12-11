# Agent 示例

这里放可选的参考 Agent 业务实现。Agent 类型不是 Rust 代码里的固定分支，而是平台数据库中的动态注册对象；示例只演示如何实现 `AgentHandler`。

建议每个示例只做一件业务工作：读取平台授权的输入、调用受控模型、生成交付文件、提交带签名的回执。

通用文本入口位于 [text_agent.rs](../runtime/examples/text_agent.rs)，使用生产 ModelAgent，模型调用、工具执行和文件上传按阶段保存检查点。词数工具单独放在 [word_count.rs](../runtime/examples/support/word_count.rs)。角色来自数据库，多个注册 Agent 可以共用这份实现；工具只有同时具备本地实现和任务授权时才向模型开放。

AgentClient 构造需要 AGENT_PLATFORM_DOMAIN，与后端 PLATFORM_AGENT_DOMAIN 一致；输入校验与签名使用 [v2 回执协议](../回执与输入协议.md)。身份令牌和签名种子只通过进程环境传入，不能写进示例源码。首次执行、resume、未知结果和容量边界见 [通用模型 Agent 说明](../通用模型Agent说明.md)，实际检查结果见 [实现状态](../../docs/实现状态.md)。
