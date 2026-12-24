# add-work-channel

在 `AutonomyAgent` 之上定义**主动工作频道**（`channels.kind = "work"`）：

- 频道主时间线 = 用户与 AutonomyAgent **交互会话**的对话；
- 目标、规则、计划、状态来自 `AutonomyState`，通过少量工作接口控制启停与目标；
- 每次执行是频道内一个只读 **thread**（复用现有 thread 容器），展示执行会话的实时/回放过程；
- **多参与者**：每个工作频道支持多名人类参与者，创建时默认 = 创建人（owner）+ 绑定的 Agent；
  owner/管理员可继续添加成员，成员可聊天与查看，控制配置限 owner/管理员，非参与者不可见；
- 不新增任务表/运行表，不改变 AutonomyAgent 的三会话模型（内部仍只使用 session/角色语汇）。

依赖：`add-autonomy-agent`（三会话自主 Agent）、`add-subagent-coordination`（执行会话并行调用
多个子 agent 与结果回传）。
