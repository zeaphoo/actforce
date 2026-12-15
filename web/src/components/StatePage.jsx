import { AlertTriangle, Lock, ShieldAlert } from 'lucide-react'

const ICONS = {
  lock: Lock,
  shield: ShieldAlert,
  warning: AlertTriangle,
}

export function StatePage({ icon = 'shield', title, description, action, secondary }) {
  const Icon = ICONS[icon] || ShieldAlert
  return (
    <div className="flex h-full w-full items-center justify-center p-6">
      <div className="max-w-md text-center">
        <div className="mx-auto mb-4 grid h-12 w-12 place-items-center rounded-xl border border-border bg-card text-muted-foreground shadow-popover">
          <Icon className="h-5 w-5" />
        </div>
        <h1 className="text-lg font-semibold tracking-[-0.01em] text-foreground">{title}</h1>
        {description ? (
          <p className="mt-2 text-[13px] leading-6 text-muted-foreground">{description}</p>
        ) : null}
        {action ? <div className="mt-5 flex justify-center gap-2">{action}</div> : null}
        {secondary ? <div className="mt-3">{secondary}</div> : null}
      </div>
    </div>
  )
}
