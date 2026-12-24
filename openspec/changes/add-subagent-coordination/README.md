# add-subagent-coordination

为现有 subagent 运行时同时补上两种协作方式：**批量轮询**（一次查询/等待多个子 agent）和
**事件驱动**（子 agent 终态持久化成父会话 inbox 事件，自动唤醒父会话处理）。
两者来自同一个终态转换源，保留现有单个 `get_subagent_result` 和可见通知行为。
