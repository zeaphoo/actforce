# Port Map 与依赖/差异审计（Phase 0）

源：`/home/ubuntu/workspace/pi-star/pi-star`（Apache-2.0，需在 `NOTICE`/`THIRD_PARTY_LICENSES`
记录移植来源与修改）；目标：`/home/ubuntu/workspace/actforce/actforce`。
原则：不引入对 `pi-star-*` crate 的运行时依赖；把需要的源码移植/改写到 `actforce-core` 新模块
（或新增 `actforce-codemode` crate），保持现有 `quickpi-*` 名称与 vendored 属性，不改
`quickpi-harness` 的 `SessionRepo/SessionStorage` 抽象（除非发现必要编译缺口，需单独记录）。

## 1. quickpi-* vs pi-star-* 实际差异（已逐文件 diff 并归一化包名）

归一化 `quickpi_*`/`pi-stars_*` 命名后：

| ActForce vendored crate | Pi Star 对应 | 实际差异（非重命名） | 结论 |
|---|---|---|---|
| `crates/quickpi-ai` | `crates/pi-star-ai` | `http.rs` +109 行：新增 settings proxy 全局、SOCKS5 支持（Pi Star 支持 socks/gzip）；`providers/mod.rs` 增 `opencode_identity_headers`；`providers/openai_completions.rs`/`anthropic/mod.rs`/`openai_responses.rs` 为 OpenCode 加 `x-opencode-session`/`x-opencode-client` 头。核心 types/provider 协议无差异 | 保持 quickpi-ai 原样；除非 ActForce 模型需 OpenCode 路由头/proxy，不搬。 |
| `crates/quickpi-agent` | `crates/pi-star-agent` | 除包名重命名外 0 行语义差异（diffstat 46+/46- 全为 `quickpi_`→`pi_star_`） | 原样使用；事件/队列/agent loop 已支持结构化事件。 |
| `crates/quickpi-tools` | `crates/pi-star-tools` | `os_env.rs` +23 行新增 `ProjectShell`/`project_shell()`；`lib.rs` re-export；`utils/process.rs` 测试 cfg 小改；其余仅重命名 | 原样使用；`ProjectShell` 仅 terminal/background task 需要，不搬。 |
| `crates/quickpi-harness` | `crates/pi-star-harness` | `agent_harness.rs` 唯一语义差异：排空队列 prompt 后 `emit_appended_messages(prompts)` 改为向 UI 宣布全部已持久化 prompt（原只 `take(queued_ids.len())`）；其余为包名/格式/测试差异 | 该 1 处差异建议补丁到 vendored `quickpi-harness/src/agent_harness.rs`（约 4036 行）或在新 runtime 接受行为；不整包替换。 |
| `crates/quickpi` | Pi Star 无对应（Pi Star core 直接建 HarnessBackend） | ActForce 自研薄适配层：`runtime.rs` 用 `InMemorySessionRepo` + SQLite hydrate、`events.rs` 有损压成 `QuickPiEvent`/`quickpi::runtime.rs` 映射 `ChatEvent` | 不搬；重写为 `actforce-core::agent_runtime::quickpi_backend`，删除 hydrate/旧事件桥。 |

缺失的 Pi Star crate/模块（ActForce 当前完全没有）：
- `crates/pi-star-codemode`（QuickJS 沙箱，`rquickjs 0.15`）及
  `crates/pi-star-core/src/agent/codemode_tool.rs`（300 行）。
- `pi-star-core` 全部域模块（`session.rs`, `session_index.rs`, `session_title.rs`, `session_stats.rs`,
  `artifacts.rs`, `checkpoints/*`, `agent/*`, `mcp_runtime.rs`, `subagent_runtime.rs`, `subagents.rs`,
  `prompt.rs`, `resources.rs`, `file_access.rs`, `file_lock.rs`, `settings.rs`, `skills.rs`，
  `transcript_notices.rs`, `files.rs` 等）——只能逐模块移植到 ActForce。
- `crates/pi-star/src/stream/{mod,sources,ws}.rs`（服务端流 hub/帧协议）与 `src/routes/sessions.rs`
  的部分投影逻辑；ActForce 仅有 channels 专用 `/api/channels/ws` hub，不通用。

## 2. 后端移植映射

### 2.1 会话 v3 存储、编解码与索引

| 目标模块（新） | Pi Star 来源（精确路径/函数） | 动作 |
|---|---|---|
| `crates/actforce-core/src/sessions/codec.rs` | `crates/pi-star-core/src/session.rs`：`SessionHeader`, `read_header`, `read_session`, `parse_session_line`, `entry_id/entry_parent_id/entry_type`, `append_lines`, `new_entry`, `message_text`；`crates/pi-star-core/src/agent/session_store.rs`：`message_to_v3`, `entry_to_v3`, `v3_to_entry`, `message_from_v3` | 移植并改 custom type 为 `actforce:*`；`session_store.rs` 中 `"pi-star:tool-selection"` 改 `"actforce:tool-selection"`；v3/entry 字段保持 Pi Star 形状 |
| `sessions/store.rs` | `crates/pi-star-core/src/agent/session_store.rs`：`V3SessionRepo`(41-150), `V3SessionStorage`(153-468), `impl SessionRepo`, `impl SessionStorage`, `create/open/list/delete/fork`, `persist/append_control/append_entry/append_record/get_entry/find_entries/find_entries_on_branch/context_on_branch/get_log/get_stats` | 移植到 `SessionRepo/SessionStorage`；Config 换 ActForce `CONFIG`/新 `SessionConfig`；会话目录改用 `<ACTFORCE_DATA_ROOT>/agent/sessions`；新增 `actforce:backend/tool-selection` 读写 |
| `sessions/repair.rs` | `session.rs`: `unresolved_tool_calls`, `repair_interrupted_tool_calls`, `read_session_repairing_interruptions` | 移植；中断 toolResult 标 `isError:true, piStarInterrupted`→改 `actforceInterrupted:true`（前端/旧字段保留兼容读取 `piStarInterrupted`） |
| `sessions/repo_ops.rs` | `session.rs`: `slice_active_branch`, `slice_active_branch_refs`, `build_context`, `build_tree`, `session_settings`, `compute_stats`, `last_assistant_entry_id`, `create_session_file[_with_parent]`, `session_dir_for_cwd`, `resolve_session_path`, `append_session_info`, `custom_entries`, `append_custom_entry`, `entry_to_ui_message`, `normalize_message`, `defer_tool_images` | 移植；custom 只认 `actforce:*`（可兼容读 `pi-star:*` 旧文件但新写仅 actforce）；去 `transcript_notices` 依赖或置空；新增 `actforce:process` 投影 |
| `sessions/custom.rs`（新） | 参考 `session.rs`: `is_subagent_*_type`, `is_tool_selection_type`, `append_custom_entry`; `agent/backend.rs`: `session_backend/set_session_backend`; `checkpoints/turns.rs`: `append/list/from_entries`; `subagent_runtime.rs`: `custom_entry_with_parent`, `append_custom_chain` | 实现 §5 全部 `actforce:*` schema 读写 helper（backend/tool-selection/checkpoints/process/subagent-status/result/meta） |
| `sessions/index.rs` | `crates/pi-star-core/src/session_index.rs`：`SessionIndex::new/scan/invalidate/clear/version/maybe_persist`；`session.rs`: `read_session_info`, `read_header_only_info`, `info()`, `SessionInfo`；`session_title.rs`: `build_transcript/parse_title` | 移植；项目解析改用 ActForce `projects` 行（`cwd == root_dir`），不用 pi-star git project resolver；索引路径 `<data_root>/cache/session-index.json`；增加 `backend`/`running`/subagent relation 字段 |
| `sessions/mod.rs` | `session.rs` 常量 `DEFAULT_TAIL=50`, `MAX_TAIL=1000`；`config.rs`: `session_file_for_id` | 新建统一 id→path 解析，扫描 sessions 目录 |

不搬：`session_search.rs`、`session_reference.rs`、`session_stats` 的 active span 简化可保留、`project.rs`
（git worktree 逻辑）、`ui_state/workspace_state`、`transcript_notices`。

### 2.2 运行时 / HarnessBackend / 引擎适配

| 目标模块（新） | Pi Star 来源 | 动作 |
|---|---|---|
| `agent_runtime/mod.rs` | `crates/pi-star-core/src/agent/mod.rs`: `AgentRegistry`(45-232), `SessionRuntime`(234-408) | 移植并抽象引擎接口（`quickpi`/`agentcore`）；去掉 `pi_rpc`；OpenTTL/reap/remove/running；会话路径由 ActForce index 解析 |
| `agent_runtime/quickpi_backend.rs` | `crates/pi-star-core/src/agent/harness_backend.rs`（3263 行）：`HarnessBackend::build/open/open_with/send/run_command/state_json/context_usage/subscribe/emit`, `WireEmitter`, `agent_event_to_wire`(2473-2560), `assistant_event_json`(2406-2465), `tool_result_json`, `agent_message_json` | 核心移植，裁剪 terminal/pi-rpc/extension/ui/notices；命令 type 适配 §3.9（camel→snake 内部映射）；模型解析改为 ActForce `llm.rs::resolve_model`；prompt 用 `quickpi::prompt`/`prompt.rs` 适配 ActForce 文案 |
| `agent_runtime/command.rs` | `harness_backend.rs`: `run_command` 分支 900-1405（prompt/abort/clear_queue/set_model/set_thinking_level/set_tools/compact/abort_compaction/set_auto_compaction/set_session_name/fork/navigate_tree/get_state/get_tools/get_last_assistant_text） | 实现 §3.9 命令面；prompt parked/queue、落盘确认、busy 锁定；删除 extension_ui/bash/pi-rpc 分支；fork/navigate 可选不暴露 |
| `agent_runtime/events.rs` | `harness_backend.rs`: `agent_event_to_wire`, `assistant_event_json`, `tool_result_json`；`ui/src/lib/agent-event-wire.ts`: `toClientAgentEvent`, `isNestedToolExecutionEvent`, `truncateCodemodeSnapshot` | 服务端生成 wire；裁剪/瘦身规则对齐 TS 实现；新增 `process_update/process_end/turn_checkpoint` |
| `agent_runtime/agentcore_backend.rs` | 复用 ActForce `crates/agent-core/src/{core.rs,types.rs}`：`ChatLoop`/`ChatLoopManager`, `ChatEvent`, `StepStatusInfo`；参考 `harness_backend.rs` prompt/queue/锁语义 | 新写 adapter：prompt 写 user entry；`ChatEvent::Token/StepStatus/Attachments/Done/Error` 映射 `message_update`/`process_*`/artifact/`agent_end`/`error`；结束时写 assistant message + `actforce:process` custom_message；不再读写 SQLite messages |
| `agent_runtime/session_runtime.rs` | `agent/mod.rs`: `SessionRuntime::{harness,state_json,debug_snapshot,touch,idle_for}`, `AgentRegistry::notify_completion` | 生命周期、in_flight/running、奖励回收、完成后触发 checkpoint commit |
| `agent_runtime/provider` 适配 | `crates/pi-star-core/src/agent/provider.rs`（702 行）仅作参考；ActForce 已有 `crates/actforce-core/src/llm.rs::resolve_model` + `quickpi::provider::ModelConfig::build` | 用 ActForce 模型表；不搬 pi-star models/settings/proxy（如需要代理设置可后续单独做） |
| `agent_runtime/harness_env.rs` | `crates/pi-star-core/src/agent/harness_env.rs`: `AllowedEnv` + `crates/pi-star-core/src/file_access.rs`: `AllowedRoots` | 移植/复用 ActForce 现有 `quickpi::env::AllowedEnv/AllowedRoots`（`crates/quickpi/src/env.rs`, `guard.rs`）；补 `allowed roots` 含项目根、会话 cwd、`files/chat`、disks |
| `agent_runtime/prompt` | `crates/pi-star-core/src/{prompt.rs,resources.rs,skills.rs}` | 仅参考 prompt/skills 组装；主体沿用 `crates/quickpi/src/prompt.rs`、`crates/actforce-core/src/skills.rs` 与 `ACTFORCE_DATA_ROOT` 隔离 |

删除/替换：
- `crates/actforce-core/src/quickpi_runtime.rs`（`QuickPiManager/QuickPiSession`、`InMemorySessionRepo`、
  hydrate、`to_chat_event`）整体移除，由 `agent_runtime` 替代。
- `crates/quickpi/src/runtime.rs` 的 `HistoryMessage`/`hydrate`/`QuickPiEvent` 旧桥可删除或仅留测试
  helper；`crates/actforce-core/src/chat.rs` 旧 WS/DB 逻辑移除。
- `agent-core` 中直接写 SQLite messages 的路径（`chat.rs::handle_ws_send`, `run_quickpi_send`, core 内
  `create_message` 调用）只通过 `agentcore_backend` 落会话文件。

### 2.3 流总线 / 路由

| 目标模块（新） | Pi Star 来源 | 动作 |
|---|---|---|
| `stream/hub.rs` | `crates/pi-star/src/stream/mod.rs`：`Hub`, `Channel`, `Ring`, `HubConfig`, `ConnHandle`, `Outbound`, `Shutdown`, `Attach`, `SubError`, `Resume`, `subscribe/attach/publish/unsubscribe/budget/shrink_idle` | 移植；只保留 `Agent`/`Sessions` 两种 kind；默认 agent 环形预算 8 MiB；去掉 terminal/file/auth/terminal input/pi-rpc 限制；seq 每 channel 独立 |
| `stream/sources.rs` | `crates/pi-star/src/stream/sources.rs`：`ChannelKind`, `Cursor`, `Source` trait, `open`, `agent_source`(348-493), `sessions_status_source`(119-243), `connected`, `announce_user_message_entry`(494-532) | 移植 agent/sessions source；agent source 直接订阅 `SessionRuntime` broadcast；snapshot 发 `connected` + 会话元数据；无 live runtime 时可懒开或空跑并释放；去掉 notices/auth/terminal/file |
| `stream/ws.rs` | `crates/pi-star/src/stream/ws.rs`（309 行）：`handler`, `run`, `handle_text`, `sub/ping/hello/unsub` | 移植；去掉 `cmd` 帧（命令统一走 HTTP，设计决策）；保留 25s Ping、frame 上限、慢消费者 1013、holder 限流；无 identity 校验 |
| `routes/sessions.rs` | `crates/pi-star/src/routes/sessions.rs`：`list`(39-122), `get_session`(124-285), `rename`(287-312), `delete`(314-334), `artifacts`(769-854), `context`(856-977), `entries`(979-1038) 及 `delete_session_file` | 移植并裁剪：适配 ActForce 项目解析/附件清理/子会话级联/backend；`get_session` 加 `backend/toolSelection/turnCheckpoints`；不搬 search/stats/fork/reference/entry detail/tool image/thinking/ui-state/notices |
| `routes/agent.rs` | `crates/pi-star/src/routes/agent.rs`：`new_session`(39-193), `get_state`(221-252), `command/run_command`(254-364), `running`(580), `lease`(584), `filter_event`(约 620) | 移植精简；路径与响应按 contracts §3.8-3.10；payload 字段 snake_case；无 pi-rpc/events SSE/debug/bash-output |
| `routes/checkpoints.rs` | `crates/pi-star/src/routes/checkpoints.rs`: `list`(约 78-150) | 仅移植 list（含 `reconcile` 与 availability）；**不搬** `status/diff/blob` 与 blob 读取（本变更明确不展示 diff） |
| `routes/files` | `crates/pi-star/src/routes/files.rs` 仅参考 allowed roots/路径规范化/Content-Disposition；ActForce 新路由 `POST/GET /api/sessions/{id}/files` + `GET /api/fs/file` + `GET /api/fs/browse` 单用户化 | 参考 `file_access.rs`/`files.rs` 路径安全实现；不搬 preview token/file-index/editor |
| `routes/projects.rs` | ActForce 现有 `crates/actforce-core/src/projects.rs` | 原地单用户化（去 owner/identity resolve、全局唯一索引、返回去 owner 字段） |
| `routes/*` 挂载 | `crates/pi-star/src/app.rs` 路由表为参考 | ActForce `app.rs` 挂 `/api/sessions`, `/api/agent`, `/stream`, `/api/fs/file`；删除 `/api/chat*` nest |

### 2.4 Artifacts / Checkpoints / fodelta

| 目标模块（新） | Pi Star 来源 | 动作 |
|---|---|---|
| `artifacts.rs` | `crates/pi-star-core/src/artifacts.rs`（947 行）：`SessionArtifact`, `collect_session_artifacts`, `collect_tool_events`, `collect_checkpoint_events`, `merge_artifact_events`, `branch_entries` | 移植并扩展为 contracts §3.6 通用 `Artifact`（kind/filePath/url/name/mime/preview/afterEntryId/turn/sources/missing）；工具识别 `write/edit/apply_patch` 可保留；加 engine/attachment 来源；缓存/live missing 刷新沿用 routes/sessions.rs artifacts |
| `checkpoints/fodelta.rs` | `crates/pi-star-core/src/checkpoints/fodelta.rs`（515 行）：`Fodelta::discover/from_bin/init/commit/diff_name_status/log_oneline/head_oid/has_worktree_changes/show`, `ALLOWED_SUBCOMMANDS`, `output_with_timeout_capped` | 移植；**仅允许** `init/commit/diff/log/show/status`，删除 `diff_patch/show` 如无 diff 使用也可保留内部不暴露；禁止 restore/rollback；发现顺序 `FODELTA_BIN`→随包 sibling→debug staging→PATH；ActForce 数据目录/桌面资源路径适配 |
| `checkpoints/store.rs` | `checkpoints/store.rs`（341 行）：`CheckpointStore`, `OpenStore`, `StoreMarker`, `TurnCommit`, `open/ensure/ensure_baseline/commit_turn/changed_files/head_oid/require_head` | 移植；marker 改 `actforce.json` (`managedBy:"actforce"`)，DOT_DIR 仍 `.fodelta`；foreign/ancestor/unsupported 状态保留 |
| `checkpoints/manager.rs` | `checkpoints/manager.rs`（455 行）：`CheckpointManager::{inspect,ensure_baseline,commit_turn,records,reconcile,reset}`, `CheckpointAvailability` | 移植；按 cwd `parking_lot::Mutex` 串行；reconcile 恢复 commit 成功 entry 未写窗口；`afterEntryId` 取最后 assistant entry；abort/失败 run 仍 commit_turn；去除 reset 或仅内部（不暴露 API） |
| `checkpoints/turns.rs` | `checkpoints/turns.rs`（271 行）：`CheckpointRecord`, `CheckpointKind`, `append/list/from_entries/baseline/latest/next_turn/for_entry/message_for` | 移植；`CUSTOM_TYPE="actforce:checkpoints"`；schema 按 contracts §5.3 |
| `checkpoints/status.rs` | `checkpoints/status.rs`: `CheckpointFileChange`, `changes`, `read`（解析 name-status -z） | 移植（只读）；`diff.rs` 不搬 |
| 生命周期接入 | `pi-star/src/routes/agent.rs` `ensure_prompt_baseline` + `pi-star/src/state.rs` `set_completion_callback` / `notify_completion`（见 `agent/mod.rs:183-195`） | 在 ActForce `SessionRuntime` run settle（含 abort）后调用 `CheckpointManager::commit_turn`，成功后向 `agent:<id>` publish `turn_checkpoint`；读取 `/sessions/{id}` 返回 `turnCheckpoints` |

### 2.5 codemode / MCP / subagent profile

| 目标模块（新） | Pi Star 来源 | 动作 |
|---|---|---|
| `crates/actforce-codemode`（新 crate，或 `crates/quickpi-codemode`） | `crates/pi-star-codemode/src/{lib.rs,source.rs}`（QuickJS 沙箱、`ToolHost`, `RunOptions`, `ScriptResult`, `CallRecord`, `parse_source`） | 移植并重命名依赖 `pi-star-ai/agent/tools`→`quickpi-*`；Cargo 加 `rquickjs = {version="0.15", features=["std"]}`；保留 `// @options`、store/load、console/image/text/exit、输出格式 |
| `agent_runtime/codemode_tool.rs` | `crates/pi-star-core/src/agent/codemode_tool.rs`（300 行）：`CodemodeTool`, `NestedHost`, `into_result`, `MODEL_ONLY_TOOLS`, `to_partial`（details.calls） | 移植；active tool 权限受 `actforce:tool-selection`/只读预设过滤；嵌套工具事件带 `parentToolCallId` 和 `<parent>/<n>` id；客户端裁剪按 contracts §4.3 |
| `mcp_runtime.rs` | `crates/pi-star-core/src/mcp_runtime.rs`（452 行）：`McpTool`, `ServerConfig`, `read_servers`, `configured_servers`, `tool_name` (`mcp__server__tool`), `Connection` stdio/HTTP JSON-RPC、`connect`/`tools`/call | 移植；配置来源改为 ActForce 现有设置/配置（不写会话文件），支持 `mcp.json`/设置中的 stdio/url/headers/env；注入 Harness 工具注册表，权限随工具预设；`exposure`/project `.pi` trust 可简化 |
| `subagent_runtime.rs` | `crates/pi-star-core/src/subagent_runtime.rs`（2384 行）：`SubagentController`, `RunInfo`, `RunStatus`, `StartRequest`, `start/resume/stop/get_subagent_result`, `run_to_completion`, `finish`, `write_status`, `acquire_slot`, `deliver_report`, `append_custom_chain`, `repair_subagent_chain`, `WRITE_CAPABLE_TOOLS`, `DEFAULT_CHILD_TOOLS` | 移植并适配 `actforce:subagent-status/result`、`actforce:subagent-meta` optional；子会话 `create_session_file_with_parent` + `actforce:backend`=quickpi；`get_subagent_result/stop_subagent/resume` 暴露为 AoI 命令/Agent 工具；own-child 校验；重启 stale→interrupted；并发预算可保留（默认 10，可配置） |
| `subagents.rs` | `crates/pi-star-core/src/subagents.rs`（899 行）：`builtin_profiles`, `list_profiles/list_runtime_profiles`, `parse_profile`, `save_profile`, `delete_profile`, `toggle_profile`, `set_builtin_enabled`, `set_max_concurrent`, `DEFAULT_TOOLS`, `BUILTIN_TOOLS`, `profile_dirs` | 移植 profile 模型（name/description/systemPrompt/tools/disallowed_tools/model/thinking/maxTurns/inheritContext/mcp/codemode）；存储改 ActForce 设置/数据目录 `<data_root>/agent/agents/settings.json` 或现有配置；暴露最小 API（可 `GET/POST/PATCH/DELETE /api/agent/profiles` 或先复用设置 API，需在后续任务 9.6 落定） |
| `agent_runtime/task_tool.rs` | `crates/pi-star-core/src/agent/task_tool.rs`（475 行） | 不搬（后台任务非本变更范围）；仅当 subagent 复用其 shell 管理时参考 |

### 2.6 前端状态层与组件

目标目录：`web/src/lib/agent/` 与 `web/src/components/chat/`。

| 目标文件（新） | Pi Star 来源 | 动作 |
|---|---|---|
| `web/src/lib/agent/types.js` | `ui/src/lib/types.ts`（SessionHeader/AgentMessage/Entry/SessionContext/SessionStats 等） | 移植为 JS（项目前端无 TS 构建强制）或保留 JSDoc；字段对齐 contracts §3/§4 |
| `web/src/lib/agent/wire.js` | `ui/src/lib/agent-event-wire.ts`: `toClientAgentEvent`, `isNestedToolExecutionEvent`, `truncateCodemodeSnapshot`, `withoutMessageSignatures`/`message-signatures.ts` | 移植过滤/裁剪；增加 `process_update/process_end/turn_checkpoint/error` 透传与未知忽略 |
| `web/src/lib/agent/streaming-message.js` | `ui/src/lib/streaming-message.ts`: `streamReducer`, `createStreamingStore`, `applyDelta`, `StreamAction` | 移植；纯 JS reducer + store |
| `web/src/lib/agent/session-state.js` | `ui/src/lib/session-state.ts`: `createInitialSessionState`, `normalizeToolResults`, `pruneActiveToolResults`, `setEarlyToolResult`, `sessionStateReducer`, `buildEarlyToolResult`；`prompt-recovery.ts` 的 `userMessageKey` | 移植全部 action；适配 `actforce:process` 投影与 composer 恢复 |
| `web/src/lib/agent/message-keys.js` | `ui/src/lib/message-keys.ts`: `messageRenderKeys`, `carryMessageKeys` | 移植 |
| `web/src/lib/agent/message-display.js` | `ui/src/lib/message-display.ts` + `turn-written-files.ts`/`turn-views.ts` 简化 | 仅保留消息分组（最终回答 vs 处理过程）、tool result/状态派生、按键/附件/toolCall 配对；不搬 process fold 记忆/notices/minimap |
| `web/src/lib/agent/artifacts.js` | `ui/src/lib/session-artifacts.ts`: `summarizeArtifactEvents`, `collectSessionArtifacts`, `mergeSessionArtifacts`, `loadSessionArtifacts`；`turn-written-files.ts`: `extractWrittenFileEvents` | 移植服务端 artifact 加载/合并；扩展 kind/url/afterEntryId；`findMissingArtifacts` 可保留走 `/api/fs/file` meta 或服务端字段 |
| `web/src/lib/agent/session-snapshot.js`（新） | 参考 `ui/src/lib/chat-lazy-load.ts`, `api-types.ts`, `agent-client.ts` 的 snapshot/分页/命令请求 | 实现 `GET /api/sessions/{id}` 快照、`before` 分页、`POST /api/agent/{id}/command`、新建会话 |
| `web/src/lib/agent/connection.js`（新） | `ui/src/lib/stream-bus.ts` 的 channel sub/cursor/gap 语义；参考 `agent-event-connection.ts` 重连 | 扩展/新建 agent 流总线（见 impact.md 边界），订阅 `agent:<id>`/`sessions:status` |
| `web/src/components/chat/ProcessFold.jsx`（新） | 参考 `MessageView.tsx`/`process-fold.ts` 的最小部分 | 简化「处理过程」：流式摘要行 + 展开步骤列表（工具名/参数/结果摘要/状态 + thinking 预览），默认结束后折叠 |
| `web/src/components/chat/TurnFiles.jsx`（新） | `ui/src/components/TurnFiles.tsx` + `TurnChanges.tsx` | 回答下方按 `afterEntryId` 的轮次文件 chips，超限折叠；不展示 diff |
| `web/src/components/chat/ArtifactPane.jsx`（改） | 参考 `ui/src/components/SessionArtifactsPane.tsx`（列表/空态/missing/rename/loading），保留 ActForce 现有外观 | 改为会话 artifact 列表 + 选中复用 `FilePreviewPane`；不增加 diff tabs |
| `web/src/lib/threadStore.js` / `aiThreads.js` / `api.js`（重写） | 参考 `ui/src/lib/agent-client.ts` + `session-state.ts` + `prompt-recovery.ts`（`prompt_rejected`/`recovered` 语义） | 见 impact.md；不再 1s 批处理/done reload/旧 WS |
| 不搬前端 | `ChatMinimap.tsx`, `TranscriptNotices.tsx`, `Trace*`, `BranchNavigator`, `FileExplorer`, `GitWorkspace`, `Terminal*`, `AgentSessionPanel(Agents 重 UI)`, `SubagentViewer/Trace`（只保留数据/索引，面板后续） | 记录在 non-goals |

## 3. 依赖审计（基于 actforce Cargo.toml/Cargo.lock）

可用（已在 workspace dependencies 或 lock 中）：
- `uuid 1.23.1`：workspace features `v4,v7,serde`（v7 可用；`actforce-core` 成员声明只写 `v4,serde`，
  继承 workspace 基础 features，如担心独立构建，显式加 `v7`）。
- `async-trait 0.1.89`：workspace + `actforce-core` 直接依赖。
- `parking_lot 0.12.5`：lock 中作为传递依赖存在，但**未在 workspace/member 直接声明**；移植
  checkpoints/manager、subagent_runtime、harness_backend 需在根 `Cargo.toml` 加
  `parking_lot = "0.12"` 并加入 `actforce-core` dependencies。
- `which 6.0.3`：`actforce-core` 已直接依赖。
- `notify 7.0.0`：workspace 已有（Pi Star 用 `notify 8`）；若移植文件 watcher 需确认 API 差异，本变更
  chat 核心不需要 watcher，可不使用/不升级。
- `reqwest 0.12.28`：workspace features `json,rustls-tls`，`actforce-core` 额外 `stream`；Pi Star 的
  `gzip`/`socks` 未启用，若未来需要 settings proxy SOCKS/压缩需加 features。
- `tokio 1.52.3`（workspace features rt-multi-thread/macros/sync/time/io-std/process/fs；quickpi crate
  用 full）；`tokio-util 0.7`（workspace rt/io，含 CancellationToken 可用）。
- `futures 0.3`（workspace）；`futures-util 0.3.32` 在 lock 中但未作为 workspace 直接依赖，可继续用
  `futures` 或显式加 `futures-util`（stream hub 若用 `SinkExt/StreamExt` 可复用 `futures`）。
- `sha2 0.10.9`、`base64 0.22`、`hex 0.4.3`（lock 有，actforce-core 未直接声明 hex；需要时显式加）、
  `mime_guess`（lock 有 1.8/2.x，版本需确认；不必要可自行扩展名映射）。
- `chrono 0.4.44`、`serde_json 1`、`serde`、`anyhow`、`thiserror`（workspace `thiserror=1`，Pi Star
  用 2；移植代码若需 v2 API 可在 member 声明 2 或适配为 1）。
- `tempfile 3.27`、`nix 0.29`、`windows-sys 0.59`、`schemars 0.8`、`jsonschema 0.18`、`globset 0.4`、
  `image 0.25`、`yaml_serde`、`similar 2`、`regex 1`、`dirs 5`、`once_cell 1`、`walkdir 2` 均可用。
- `ignore`：lock/workspace **缺失**；仅 `session_search`/file search 需要，本次聊天核心不移植，无需添加。
- `portable-pty 0.9`：lock 中可见但属于 terminal，不移植/不加。
- `indexmap`：lock 有 `1.9.3`，Pi Star 用 `2`；本移植核心模块可不依赖（用 `serde_json::Map`/`BTreeMap`），
  若移植需保持顺序的代码再添加 `indexmap 2`，不要混用 1.9。

**必须新增（缺失）**：
1. `rquickjs = { version = "0.15", features = ["std"] }`（Cargo.lock 完全缺失）：codemode 沙箱必需；
   新增 crate `actforce-codemode`（或放 `crates/quickpi-codemode`）并加入 workspace members。
2. `parking_lot = "0.12"` 显式声明（已锁定版本 0.12.5，离线可用）。
3. `async-stream = "0.3"`（lock 缺失）：仅当服务端 stream 使用 `async_stream::stream!`；建议改用
   `tokio::sync::mpsc`/手写 future 避免加依赖；若直接移植 Pi Star `sources.rs` 的 stream 宏需加。
4. `hex = "0.4"` 若 subagent/fodelta 需要编码；lock 已有 0.4.3，直接声明即可。
5. `notify 8`：不建议升级；不移植 watcher 则不改。

许可证/NOTICE：Pi Star 为 Apache-2.0；QuickPI vendored 已标注 `MIT OR Apache-2.0`。移植 Pi Star 源码
须在 `NOTICE`/`THIRD_PARTY_LICENSES`（或 `crates/actforce-core/NOTICE`）记录来源仓库、版本/commit、
Apache-2.0 文本与修改说明；fodelta 二进制随包需附其许可证（按 fodelta 发行许可记录）与版本探测
（`FODELTA_BIN`/sibling/`PATH`），CI 缺二进制时 fodelta 测试显式 skip 而非静默通过；UI/后端测试用
`quickpi-ai` 的 `FauxProvider`（现有 `quickpi` 测试已用 `FauxScript`）或脚本 mock provider。
