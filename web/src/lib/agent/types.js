/**
 * Shared wire/session/artifact shape constants and JSDoc typedefs for ActForce's
 * agent data layer. Keep this module free of framework imports; it is consumed
 * by plain JS reducers and tests as well as the React UI.
 *
 * Field names mirror `openspec/changes/align-chat-with-pi-star/implementation/contracts.md`.
 */

export const SESSION_VERSION = 3
export const STREAM_PROTOCOL_VERSION = 1

/** @typedef {'user'|'assistant'|'toolResult'|'custom'|'bashExecution'|'system'} MessageRole */
/** @typedef {'text'|'thinking'|'toolCall'|'image'} AssistantBlockType */
/** @typedef {'quickpi'|'agentcore'} BackendKind */
/** @typedef {'off'|'minimal'|'low'|'medium'|'high'|'xhigh'|'max'} ThinkingLevel */
/** @typedef {'running'|'queued'|'starting'|'completed'|'failed'|'aborted'|'interrupted'} SubagentStatus */
/** @typedef {'added'|'modified'|'renamed'|'deleted'} ArtifactStatus */
/** @typedef {'tool'|'checkpoint'|'engine'} ArtifactSource */
/** @typedef {'file'|'url'|'document'|'image'|'custom'} ArtifactKind */

export const MESSAGE_ROLES = Object.freeze([
  'user',
  'assistant',
  'toolResult',
  'custom',
  'bashExecution',
  'system',
])

export const ASSISTANT_BLOCK_TYPES = Object.freeze([
  'text',
  'thinking',
  'toolCall',
  'image',
])

export const BACKENDS = Object.freeze(['quickpi', 'agentcore'])

/**
 * Capabilities the UI may surface for each runtime backend. Keep this in sync
 * with `agent_runtime/mod.rs` + `agent_runtime/agentcore.rs`: AgentCore is a
 * legacy adapter without compaction/queue/tool-catalog support.
 */
export const BACKEND_CAPABILITIES = Object.freeze({
  quickpi: Object.freeze({
    compaction: true,
    autoCompaction: true,
    queue: true,
    toolCatalog: true,
  }),
  agentcore: Object.freeze({
    compaction: false,
    autoCompaction: false,
    queue: false,
    toolCatalog: false,
  }),
})

const UNAVAILABLE_BACKEND_CAPABILITIES = Object.freeze({
  compaction: false,
  autoCompaction: false,
  queue: false,
  toolCatalog: false,
})

export function getBackendCapabilities(backend) {
  return BACKEND_CAPABILITIES[backend] || UNAVAILABLE_BACKEND_CAPABILITIES
}

export const THINKING_LEVELS = Object.freeze([
  'off',
  'minimal',
  'low',
  'medium',
  'high',
  'xhigh',
  'max',
])

export const SUBAGENT_STATUSES = Object.freeze([
  'queued',
  'starting',
  'running',
  'completed',
  'failed',
  'aborted',
  'interrupted',
])

export const ARTIFACT_KINDS = Object.freeze([
  'file',
  'url',
  'document',
  'image',
  'custom',
])

export const ARTIFACT_STATUSES = Object.freeze([
  'added',
  'modified',
  'renamed',
  'deleted',
])

export const ARTIFACT_SOURCES = Object.freeze([
  'checkpoint',
  'engine',
  'tool',
])

/** Custom entry/message types frozen in contracts §5. */
export const CUSTOM_TYPES = Object.freeze({
  BACKEND: 'actforce:backend',
  TOOL_SELECTION: 'actforce:tool-selection',
  CHECKPOINTS: 'actforce:checkpoints',
  PROCESS: 'actforce:process',
  SUBAGENT_STATUS: 'actforce:subagent-status',
  SUBAGENT_RESULT: 'actforce:subagent-result',
  SUBAGENT_META: 'actforce:subagent-meta',
  ARTIFACT: 'actforce:artifact',
})

/** Session entry types from pi v3 / contracts §5. */
export const SESSION_ENTRY_TYPES = Object.freeze([
  'message',
  'model_change',
  'thinking_level_change',
  'session_info',
  'compaction',
  'branch_summary',
  'custom',
  'custom_message',
  'label',
  'raw',
])

/**
 * Server -> client wire event types. The browser ignores anything outside this
 * set (see `wire.js`).
 */
export const WIRE_EVENT_TYPES = Object.freeze([
  'connected',
  'agent_start',
  'agent_end',
  'agent_settled',
  'prompt_done',
  'prompt_error',
  'message_start',
  'message_update',
  'message_end',
  'tool_execution_start',
  'tool_execution_update',
  'tool_execution_end',
  'queue_update',
  'process_update',
  'process_end',
  'retry_scheduled',
  'compaction_start',
  'compaction_end',
  'turn_checkpoint',
  'error',
  'heartbeat',
])

/**
 * Server wire events deliberately omitted from browser projection.
 * `turn_start` / `turn_end` carry no display data; `entry_appended` can carry a
 * full custom entry (including large codemode stores).
 */
export const OMITTED_WIRE_EVENT_TYPES = Object.freeze([
  'turn_start',
  'turn_end',
  'entry_appended',
])

/** Assistant `message_update.assistantMessageEvent` types. */
export const ASSISTANT_DELTA_TYPES = Object.freeze([
  'text_start',
  'text_delta',
  'text_end',
  'thinking_start',
  'thinking_delta',
  'thinking_end',
  'toolcall_start',
  'toolcall_delta',
  'toolcall_end',
  'done',
  'error',
])

export const PROCESS_STATUSES = Object.freeze([
  'running',
  'completed',
  'failed',
  'aborted',
  'interrupted',
])

export const PROCESS_TYPES = Object.freeze([
  'progress',
  'info',
  'success',
  'warning',
  'error',
])

export const COMPACTION_REASONS = Object.freeze([
  'manual',
  'threshold',
  'overflow',
  'auto',
])

/** Commands accepted by `POST /api/agent/{id}/command`. */
export const COMMAND_TYPES = Object.freeze([
  'prompt',
  'steer',
  'followUp',
  'abort',
  'compact',
  'abortCompaction',
  'setModel',
  'setThinkingLevel',
  'setTools',
  'setAutoCompaction',
  'setBackend',
  'setSessionName',
  'getState',
  'getTools',
  'clearQueue',
  'navigateTree',
  'forkBranch',
  'clone',
  'stopSubagent',
  'getSubagentResult',
  'resumeSubagent',
])

export const STREAMING_BEHAVIORS = Object.freeze(['steer', 'followUp'])

/** Frozen field lists for contract shapes (useful for validation/tests). */
export const ARTIFACT_FIELDS = Object.freeze([
  'id',
  'kind',
  'filePath',
  'relativePath',
  'url',
  'name',
  'mime',
  'preview',
  'afterEntryId',
  'turn',
  'lastWriteAt',
  'writes',
  'status',
  'originalPath',
  'sources',
  'missing',
])

export const SESSION_SNAPSHOT_FIELDS = Object.freeze([
  'sessionId',
  'filePath',
  'info',
  'leafId',
  'tree',
  'snapshotRevision',
  'context',
  'stats',
  'contextUsage',
  'turnCheckpoints',
])

export const SESSION_INFO_FIELDS = Object.freeze([
  'path',
  'id',
  'cwd',
  'name',
  'created',
  'modified',
  'messageCount',
  'firstMessage',
  'detailsPending',
  'parentSessionId',
  'relation',
  'projectId',
  'projectName',
  'projectRoot',
  'backend',
  'running',
  'subagentStatus',
  'model',
  'modelFallback',
  'thinkingLevel',
  'toolSelection',
])

export const TURN_CHECKPOINT_FIELDS = Object.freeze([
  'afterEntryId',
  'oid',
  'parent',
  'turn',
  'files',
  'createdAt',
  'message',
])

export const ARTIFACT_REQUIRED_FIELDS = Object.freeze([
  'kind',
  'name',
  'writes',
  'sources',
  'missing',
])

/**
 * @typedef {Object} TextContent
 * @property {'text'} type
 * @property {string} text
 */

/**
 * @typedef {Object} ImageSource
 * @property {'base64'|'url'} [type]
 * @property {string} [media_type]
 * @property {string} [data]
 * @property {string} [url]
 */

/**
 * @typedef {Object} ImageContent
 * @property {'image'} type
 * @property {ImageSource} [source]
 * @property {boolean} [deferred]
 * @property {string} [mediaType]
 * @property {string} [url]
 */

/**
 * @typedef {Object} ThinkingContent
 * @property {'thinking'} type
 * @property {string} thinking
 * @property {boolean} [deferred]
 * @property {string} [url] Deferred full-text endpoint from the snapshot.
 */

/**
 * @typedef {Object} ToolCallContent
 * @property {'toolCall'} type
 * @property {string} toolCallId
 * @property {string} toolName
 * @property {Record<string, unknown>} input
 * @property {string} [rawInput] Client-only streaming buffer; never persisted.
 */

/**
 * @typedef {TextContent|ImageContent|ThinkingContent|ToolCallContent} AssistantContentBlock
 */

/**
 * @typedef {Object} UserMessage
 * @property {'user'} role
 * @property {string|(TextContent|ImageContent)[]} content
 * @property {number} [timestamp]
 * @property {Array<Record<string, unknown>>} [attachments]
 */

/**
 * @typedef {Object} AgentUsage
 * @property {number} input
 * @property {number} output
 * @property {number} cacheRead
 * @property {number} cacheWrite
 * @property {{input:number,output:number,cacheRead:number,cacheWrite:number,total:number}} cost
 */

/**
 * @typedef {Object} AssistantMessage
 * @property {'assistant'} role
 * @property {AssistantContentBlock[]} content
 * @property {string} [model]
 * @property {string} [provider]
 * @property {string} [stopReason]
 * @property {string} [errorMessage]
 * @property {number} [timestamp]
 * @property {number} [durationMs]
 * @property {AgentUsage} [usage]
 */

/**
 * @typedef {Object} ToolResultMessage
 * @property {'toolResult'} role
 * @property {string} toolCallId
 * @property {string} [toolName]
 * @property {(TextContent|ImageContent)[]} content
 * @property {boolean} [isError]
 * @property {boolean} [actforceInterrupted]
 * @property {boolean} [piStarInterrupted]
 * @property {unknown} [details]
 * @property {number} [timestamp]
 * @property {number} [durationMs]
 * @property {AgentUsage} [usage]
 */

/**
 * @typedef {Object} CustomMessage
 * @property {'custom'} role
 * @property {string} customType
 * @property {string|(TextContent|ImageContent)[]} content
 * @property {boolean} display
 * @property {unknown} [details]
 * @property {number} [timestamp]
 */

/**
 * @typedef {Object} BashExecutionMessage
 * @property {'bashExecution'} role
 * @property {string} command
 * @property {string} output
 * @property {number} [exitCode]
 * @property {boolean} [truncated]
 * @property {string} [fullOutputPath]
 * @property {number} [timestamp]
 */

/**
 * @typedef {UserMessage|AssistantMessage|ToolResultMessage|CustomMessage|BashExecutionMessage} AgentMessage
 */

/**
 * @typedef {Object} SessionHeader
 * @property {'session'} type
 * @property {number} [version]
 * @property {string} id
 * @property {string} timestamp
 * @property {string} cwd
 * @property {string} [parentSession]
 */

/**
 * @typedef {Object} SessionEntryBase
 * @property {string} type
 * @property {string} id
 * @property {string|null} parentId
 * @property {string} timestamp
 */

/**
 * @typedef {Object} SessionContext
 * @property {AgentMessage[]} messages
 * @property {string[]} entryIds
 * @property {string|null} oldestEntryId
 * @property {boolean} hasMore
 * @property {number} [turnsBefore]
 * @property {string} [thinkingLevel]
 * @property {{provider:string,modelId:string}|null} [model]
 */

/**
 * @typedef {Object} ContextUsage
 * @property {number} tokens
 * @property {number} contextWindow
 * @property {number|null} percent
 */

/**
 * @typedef {Object} SessionStats
 * @property {number} userMessages
 * @property {number} assistantMessages
 * @property {number} toolCalls
 * @property {number} toolResults
 * @property {number} totalMessages
 * @property {{input:number,output:number,cacheRead:number,cacheWrite:number,total:number}} tokens
 * @property {number} cost
 */

/**
 * @typedef {Object} TurnCheckpoint
 * @property {string} afterEntryId
 * @property {string} oid
 * @property {string} parent
 * @property {number} turn
 * @property {Array<{filePath:string,status:ArtifactStatus,originalPath?:string}>} files
 * @property {string} createdAt
 * @property {string} [message]
 */

/**
 * @typedef {Object} BackendOption
 * @property {BackendKind|string} id
 * @property {string} label
 * @property {boolean} available
 */

/**
 * @typedef {Object} SessionSnapshot
 * @property {string} sessionId
 * @property {string} filePath
 * @property {Record<string, unknown>} info
 * @property {string|null} leafId
 * @property {Array<Record<string, unknown>>} [tree]
 * @property {string} snapshotRevision
 * @property {SessionContext} context
 * @property {SessionStats} [stats]
 * @property {ContextUsage|null} [contextUsage]
 * @property {TurnCheckpoint[]} [turnCheckpoints]
 */

/**
 * @typedef {Object} Artifact
 * @property {string} [id]
 * @property {ArtifactKind} kind
 * @property {string} [filePath]
 * @property {string} [relativePath]
 * @property {string} [url]
 * @property {string} name
 * @property {string|null} [mime]
 * @property {unknown} [preview]
 * @property {string} [afterEntryId]
 * @property {number} [turn]
 * @property {number} [lastWriteAt]
 * @property {number} writes
 * @property {ArtifactStatus} [status]
 * @property {string} [originalPath]
 * @property {ArtifactSource[]} sources
 * @property {boolean} missing
 */

/**
 * @typedef {Object} AgentState
 * @property {boolean} [running]
 * @property {boolean} [isStreaming]
 * @property {boolean} [isCompacting]
 * @property {{provider?:string,id?:string,name?:string,fallback?:boolean,contextWindow?:number}|null} [model]
 * @property {boolean} [modelFallback]
 * @property {ContextUsage|null} [contextUsage]
 * @property {{preset?:string|null,tools?:string[]}} [toolSelection]
 * @property {string} [thinkingLevel]
 * @property {{steering?:Array<string>,followUp?:Array<string>}} [queuedMessages]
 * @property {Array<string>} [parkedMessages]
 * @property {{steering:Array<string>,followUp:Array<string>,parked:Array<string>}} [queued]
 * @property {boolean} [autoCompaction]
 * @property {Array<string>} [activeTools]
 * @property {BackendKind} [backend]
 */

/**
 * @typedef {Object} QueueRecall
 * @property {Array<string>} steering
 * @property {Array<string>} followUp
 * @property {Array<string>} parked
 * @property {number} cleared
 * @property {Array<string>} texts
 * @property {string} text
 */

/**
 * @typedef {Object} AgentCommand
 * @property {string} type One of `COMMAND_TYPES`.
 * @property {string} [message]
 * @property {'steer'|'followUp'} [streamingBehavior]
 * @property {string} [llm_model_id]
 * @property {string} [thinking_level]
 * @property {string[]} [tool_names]
 * @property {string} [preset]
 * @property {boolean} [enabled]
 * @property {BackendKind} [backend]
 * @property {string} [name]
 * @property {string} [session_id]
 */

/**
 * @typedef {Object} WireEvent
 * @property {string} type One of `WIRE_EVENT_TYPES`.
 * @property {Record<string, unknown>} [assistantMessageEvent]
 * @property {Record<string, unknown>} [process]
 * @property {Record<string, unknown>} [message]
 * @property {unknown} [error]
 */
