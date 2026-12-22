/**
 * Resolve an assistant message's model display name from the message's own
 * provider/model fields and the loaded provider/model catalog, without React
 * or network access.
 */

function nonEmptyString(value) {
  return typeof value === 'string' && value.trim() ? value.trim() : null
}

function sameName(left, right) {
  return Boolean(left && right)
    && left.toLowerCase() === right.toLowerCase()
}

function modelMatches(model, modelRef) {
  if (!model || typeof model !== 'object' || !modelRef) return false
  const target = modelRef.toLowerCase()
  const ids = [
    nonEmptyString(model.model_id),
    nonEmptyString(model.id),
    nonEmptyString(model.name),
  ].filter(Boolean)
  return ids.some((id) => {
    const lower = id.toLowerCase()
    return lower === target || target.endsWith(`/${lower}`)
  })
}

function modelDisplayName(model, modelRef) {
  const name = nonEmptyString(model?.name)
    || nonEmptyString(model?.model_id)
    || nonEmptyString(model?.id)
  return name || modelRef || undefined
}

/**
 * Resolve the display label for an assistant message header.
 *
 * The message's own `provider`/`model` (or `responseModel`) win; matching
 * entries in `providers` supply the configured model display name. When the
 * catalog has no match, the message's raw model string is shown rather than an
 * empty label. Selection fallbacks (`currentModel`, `sessionModel`,
 * `effectiveModelName`) are used only for messages that carry no model fields
 * at all (older transcripts / early live frames).
 */
export function resolveAssistantModelName(message, options = {}) {
  const providers = Array.isArray(options.providers) ? options.providers : []
  const messageModel = nonEmptyString(message?.responseModel) || nonEmptyString(message?.model)
  const messageProvider = nonEmptyString(message?.provider)

  if (messageModel || messageProvider) {
    if (messageModel) {
      const normalizedProvider = messageProvider ? messageProvider.toLowerCase() : null
      const matchingProviders = providers.filter((provider) => {
        if (!provider || typeof provider !== 'object') return false
        if (!normalizedProvider) return true
        const id = nonEmptyString(provider.id)
        const name = nonEmptyString(provider.name)
        return sameName(id, normalizedProvider) || sameName(name, normalizedProvider)
      })
      for (const provider of matchingProviders) {
        const models = Array.isArray(provider.models) ? provider.models : []
        const match = models.find((model) => modelMatches(model, messageModel))
        if (match) return modelDisplayName(match, messageModel)
      }
      // With no provider on the message (or one not in the catalog), allow a
      // match from any provider's model list.
      if (!normalizedProvider || matchingProviders.length === 0) {
        for (const provider of providers) {
          const models = Array.isArray(provider?.models) ? provider.models : []
          const match = models.find((model) => modelMatches(model, messageModel))
          if (match) return modelDisplayName(match, messageModel)
        }
      }
    }
    if (messageModel) return messageModel
    if (messageProvider) {
      const sessionModel = options.sessionModel
      if (
        sessionModel
        && (sameName(nonEmptyString(sessionModel.provider), messageProvider)
          || sameName(nonEmptyString(sessionModel.name), messageProvider))
      ) {
        const fallback = nonEmptyString(sessionModel.name) || nonEmptyString(sessionModel.modelId)
        if (fallback) return fallback
      }
      return messageProvider
    }
  }

  const currentModel = options.currentModel
  if (currentModel && typeof currentModel === 'object') {
    const resolved = nonEmptyString(currentModel.name)
      || nonEmptyString(currentModel.model_id)
      || nonEmptyString(currentModel.id)
    if (resolved) return resolved
  }
  const effective = nonEmptyString(options.effectiveModelName)
  if (effective) return effective
  const sessionModel = options.sessionModel
  if (sessionModel && typeof sessionModel === 'object') {
    const resolved = nonEmptyString(sessionModel.name) || nonEmptyString(sessionModel.modelId)
    if (resolved) return resolved
  }
  return undefined
}
