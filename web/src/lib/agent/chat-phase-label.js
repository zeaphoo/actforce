/**
 * The status line shown while the agent is working. Ported from Pi Star's
 * `chat-phase-label.ts`; the translation function may return any string.
 */

export function runStatePhase(prev, isStreaming) {
  if (prev?.kind === 'running_tools' && prev.tools.length > 0) return prev
  return isStreaming ? { kind: 'waiting_model' } : { kind: 'running_command' }
}

export function phaseLabel(phase, t, isCompacting = false, queuedCount = 0) {
  if (isCompacting) {
    return queuedCount > 0
      ? t('chat.compactingQueued', { count: queuedCount })
      : t('chat.compacting')
  }
  if (phase?.kind === 'running_tools') {
    const tools = Array.isArray(phase.tools) ? phase.tools : []
    const latest = tools[tools.length - 1]
    if (latest?.progress) {
      return `${t('chat.runningNamedTool', { name: latest.name })} ${latest.progress}`
    }
    const names = tools.map((tool) => tool?.name).filter(Boolean)
    if (names.length === 0) return t('chat.runningTool')
    if (names.length === 1) return t('chat.runningNamedTool', { name: names[0] })
    if (names.length <= 3) return t('chat.runningTools', { names: names.join(', ') })
    return t('chat.runningToolsMore', { names: names.slice(0, 2).join(', '), count: names.length - 2 })
  }
  if (phase?.kind === 'waiting_model') return t('chat.waitingModel')
  if (phase?.kind === 'running_command') return t('chat.runningCommand')
  return null
}
