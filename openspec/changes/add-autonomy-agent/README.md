# add-autonomy-agent

设计 **AutonomyAgent（自主 Agent）**：一个自主 Agent 由三个 QuickPI runtime / session 组成——
**交互会话**（响应用户与外部输入）、**思考会话**（按目标主动思考与探索）、**执行会话**
（执行任务，可调用多个 subagent）。三者通过共享的持久状态和事件路由协作。
本变更仅定义设计与未来实现任务，不立即写代码。
