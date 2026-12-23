/**
 * Pure state machine for the in-panel "Add model service" view (ActForce §D2).
 *
 * choose -> auth (when needed) -> connecting -> done | error.
 * Choosing a segment switches between recommended/local/custom. Search text,
 * region preference, showAll/revealedMore and scroll position live only in
 * component memory (nothing is written to storage).
 */

export const ADD_FLOW_SEGMENTS = Object.freeze(['recommended', 'local', 'custom'])
export const ADD_FLOW_STEPS = Object.freeze(['choose', 'auth', 'connecting', 'done', 'error'])

/** Default segment for an entry point: recommended when available, else local. */
export function defaultAddSegmentForView(hasAvailableRecommendations) {
  return hasAvailableRecommendations ? 'recommended' : 'local'
}

export const defaultAddSegment = defaultAddSegmentForView

export function createAddFlowState(regionPreference = 'auto') {
  return {
    step: 'choose',
    segment: 'recommended',
    query: '',
    regionPreference,
    showAll: false,
    revealedMore: false,
    selection: null,
    summary: null,
    error: null,
    scrollTop: 0,
  }
}

/**
 * Leave the flow (back to overview/advanced) while remembering search,
 * region, scroll and expansion state for the next open. Only transient
 * step/selection/summary/error are cleared.
 */
export function leaveAddFlow(state) {
  return {
    ...state,
    step: 'choose',
    segment: 'recommended',
    selection: null,
    summary: null,
    error: null,
  }
}

export function openAddFlow(state, segment = 'recommended') {
  return {
    ...leaveAddFlow(state),
    segment: ADD_FLOW_SEGMENTS.includes(segment) ? segment : 'recommended',
  }
}

export function resetAddFlow(regionPreference = 'auto') {
  return createAddFlowState(regionPreference)
}

export function reduceAddFlow(state, event) {
  if (!event || typeof event !== 'object') return state
  switch (event.type) {
    case 'open':
      return openAddFlow(state, event.segment)
    case 'segment':
      if (!ADD_FLOW_SEGMENTS.includes(event.segment)) return state
      return { ...state, segment: event.segment }
    case 'query':
      return { ...state, query: String(event.query == null ? '' : event.query) }
    case 'region':
      return { ...state, regionPreference: event.preference }
    case 'open-more':
      return { ...state, revealedMore: true }
    case 'open-all':
      return { ...state, revealedMore: false, showAll: true }
    case 'close-more':
      return { ...state, revealedMore: false, showAll: false }
    case 'scroll':
      return { ...state, scrollTop: Math.max(0, Number(event.scrollTop) || 0) }
    case 'select-auth':
      return {
        ...state,
        step: 'auth',
        selection: {
          providerId: event.providerId,
          providerName: event.providerName,
          authType: event.authType,
        },
        summary: null,
        error: null,
      }
    case 'begin-connect': {
      if (!state.selection && !event.providerId) return state
      const sameSelection = state.selection && state.selection.providerId === event.providerId
      const providerId = event.providerId ?? state.selection?.providerId
      const providerName = event.providerName ?? state.selection?.providerName ?? providerId
      if (!providerId || !providerName) return state
      const authType = event.authType ?? (sameSelection ? state.selection.authType : 'apikey')
      return {
        ...state,
        step: 'connecting',
        selection: {
          providerId,
          providerName,
          authType,
        },
        summary: null,
        error: null,
      }
    }
    case 'connected':
      return {
        ...state,
        step: 'done',
        summary: event.summary || null,
        error: null,
      }
    case 'failed':
      return {
        ...state,
        step: 'error',
        summary: null,
        error: typeof event.message === 'string' ? event.message : String(event.message ?? ''),
      }
    case 'retry-connect':
      if (!state.selection && !state.summary) return state
      return {
        ...state,
        step: 'connecting',
        summary: null,
        error: null,
      }
    case 'back':
      return backAddFlow(state).state
    case 'escape':
      return escapeAddFlow(state).state
    case 'leave':
      return leaveAddFlow(state)
    default:
      return state
  }
}

/**
 * Step back one level: done -> overview; error/connecting -> auth (when the
 * original action needed a form) else choose; auth -> choose; choose in the
 * all-services expanded state -> preview; choose -> leave. Query, region,
 * scroll and expansion memory survive every step (except explicit Escape at
 * the root, which clears the query before leaving).
 */
export function backAddFlow(state) {
  switch (state.step) {
    case 'done':
      return { state: leaveAddFlow(state), exitTo: 'overview' }
    case 'error':
    case 'connecting': {
      const returnsToAuth = state.selection?.authType === 'oauth'
        || state.selection?.authType === 'apikey'
      return {
        state: {
          ...state,
          step: returnsToAuth ? 'auth' : 'choose',
          summary: null,
          error: null,
        },
        exitTo: null,
      }
    }
    case 'auth':
      return {
        state: {
          ...state,
          step: 'choose',
          selection: null,
          summary: null,
          error: null,
        },
        exitTo: null,
      }
    case 'choose':
      if (state.showAll) {
        return { state: { ...state, showAll: false }, exitTo: null }
      }
      if (state.revealedMore) {
        return { state: { ...state, revealedMore: false }, exitTo: null }
      }
      return { state: leaveAddFlow(state), exitTo: 'return' }
    default:
      return { state, exitTo: null }
  }
}

/** Escape behaves like Back, and at the root also clears an active search. */
export function escapeAddFlow(state) {
  if (state.step === 'choose' && !state.showAll && !state.revealedMore && state.query.trim()) {
    return { state: { ...state, query: '' }, exitTo: null }
  }
  return backAddFlow(state)
}
