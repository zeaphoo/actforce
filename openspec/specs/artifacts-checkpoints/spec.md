# artifacts-checkpoints Specification

## Purpose
TBD - created by archiving change align-chat-with-pi-star. Update Purpose after archive.

## Requirements

### Requirement: 每轮 fodelta checkpoint
系统 SHALL 在首次 prompt 前建立 fodelta baseline，并在每个 run 结算（含 abort）且工作区有变化时
提交一轮 checkpoint，把 `actforce:checkpoints` custom entry（含 `oid/parent/turn/afterEntryId/files`）
写入会话文件；fodelta 适配器 MUST 仅允许 `init/commit/diff/log/show/status`，MUST NOT 调用
`restore/rollback` 或修改工作区文件；会话读取 MUST 返回 `turnCheckpoints`，提交后 MUST 通过
`turn_checkpoint` 事件通知。

#### Scenario: 每轮改动关联回答
- **WHEN** 一个 run 通过 bash 或文件工具修改两个文件后结束
- **THEN** 会话文件 MUST 出现一条带 oid 与两个文件记录的 turn checkpoint，且 `afterEntryId` 指向该轮
  最终 assistant entry

### Requirement: Artifact 聚合与展示（无 diff）
服务端 SHALL 通过 `GET /api/sessions/{id}/artifacts?leafId=` 按 active branch 聚合成功文件工具
写入、checkpoint 改动文件与引擎产出附件/输出；合并同路径记录并维护 `writes/lastWriteAt/status/
originalPath/sources/missing` 字段；删除不得新增 artifact 行。前端 SHALL 在回答下方展示该轮改动
chips，并在右侧 Artifact 面板展示会话 artifact 列表与现有文件预览；本期 MUST NOT 展示 diff 或
checkpoint diff 接口。

#### Scenario: 失败写入不计入 artifact
- **WHEN** 工具调用以错误结束或文件随后从磁盘删除
- **THEN** 失败调用 MUST 不产生 artifact；已记录后消失的文件 MUST 仍保留并标记 `missing`

#### Scenario: 预览产出文件
- **WHEN** 用户点击回答下方的轮次文件 chip 或右侧 artifact 列表条目
- **THEN** 界面 MUST 在右侧预览面板中打开该文件/内容预览，不显示 diff 视图

### Requirement: 打包提供 fodelta
桌面/发行构建 SHALL 随包提供可发现的 fodelta 可执行文件（支持 `FODELTA_BIN` 覆盖），缺少时
checkpoint 能力 MUST 明确降级/报错，不得静默写入错误状态。

#### Scenario: fodelta 缺失
- **WHEN** 运行环境无法发现或探测 fodelta 二进制
- **THEN** 会话仍可正常对话，artifact 仅使用工具/引擎来源，checkpoint 不产生记录并给出可诊断日志
