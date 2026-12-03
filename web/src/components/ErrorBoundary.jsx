import { Component } from 'react'
import { StatePage } from './StatePage'
import { translate } from '../lib/i18n'

/**
 * Route-level error boundary: a broken page must not blank the whole shell.
 */
export class ErrorBoundary extends Component {
  constructor(props) {
    super(props)
    this.state = { error: null }
  }

  static getDerivedStateFromError(error) {
    return { error }
  }

  componentDidCatch(error, info) {
    console.error('Route crashed:', error, info)
  }

  render() {
    if (!this.state.error) return this.props.children
    return (
      <StatePage
        icon="warning"
        title={translate('app.crashedTitle')}
        description={translate('app.crashedDesc')}
        action={
          <button
            type="button"
            onClick={() => window.location.reload()}
            className="inline-flex h-8 items-center rounded-md bg-primary px-3 text-xs font-medium text-primary-foreground hover:bg-primary/90"
          >
            {translate('app.reload')}
          </button>
        }
      />
    )
  }
}

export default ErrorBoundary
