import { useEffect, useState } from 'react'

import { getChannelsStore } from './store'

/**
 * Subscribe a component to the channel store. `start()` is idempotent, so every
 * page mounting the hook simply asks for the shared connection.
 */
export function useChannelsStore() {
  const store = getChannelsStore()
  const [state, setState] = useState(store.state)

  useEffect(() => {
    store.start()
    setState(store.state)
    return store.subscribe(setState)
  }, [store])

  return [state, store]
}
