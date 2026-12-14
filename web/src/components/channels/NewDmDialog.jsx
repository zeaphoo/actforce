import { useEffect, useMemo, useState } from 'react'
import { Check, Search, Users } from 'lucide-react'
import { Button } from '../ui/button'
import { Input } from '../ui/input'
import { Modal } from '../ui/modal'
import { getStoredIdentity } from '../../lib/auth'
import { useI18n } from '../../lib/i18n'
import { cn } from '../../lib/utils'
import { toast } from '../Toast'

export function NewDmDialog({ open, onClose, identities = [], onCreate }) {
  const { t } = useI18n()
  const [selected, setSelected] = useState([])
  const [query, setQuery] = useState('')
  const [busy, setBusy] = useState(false)
  const self = getStoredIdentity()

  useEffect(() => {
    if (!open) return
    setSelected([])
    setQuery('')
    setBusy(false)
  }, [open])

  const candidates = useMemo(() => {
    const q = query.trim().toLowerCase()
    return identities
      .filter((entry) => entry.id !== self)
      .filter((entry) => !q || String(entry.display_name || '').toLowerCase().includes(q))
  }, [identities, query, self])

  function toggle(id) {
    setSelected((prev) => (prev.includes(id) ? prev.filter((item) => item !== id) : [...prev, id]))
  }

  async function submit() {
    if (!selected.length || busy) return
    setBusy(true)
    try {
      await onCreate({
        kind: selected.length > 1 ? 'group_dm' : 'dm',
        recipients: selected,
      })
      onClose()
    } catch (error) {
      toast.error(error.message)
    } finally {
      setBusy(false)
    }
  }

  return (
    <Modal
      open={open}
      onClose={onClose}
      title={t('chat.newDm')}
      footer={
        <div className="flex justify-end gap-2">
          <Button variant="secondary" onClick={onClose}>
            {t('channels.cancel')}
          </Button>
          <Button onClick={submit} disabled={!selected.length || busy}>
            {t('channels.create')}
          </Button>
        </div>
      }
    >
      <div className="space-y-3 p-4">
        <div className="flex h-8 items-center gap-1.5 rounded-md border border-border bg-card px-2 focus-within:border-primary">
          <Search className="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
          <Input
            autoFocus
            value={query}
            onChange={(event) => setQuery(event.target.value)}
            placeholder={t('chat.dm.search')}
            className="h-6 border-0 bg-transparent px-0 focus:border-0"
          />
        </div>
        <div className="max-h-64 overflow-y-auto">
          {candidates.length ? (
            candidates.map((entry) => {
              const active = selected.includes(entry.id)
              return (
                <button
                  key={entry.id}
                  type="button"
                  onClick={() => toggle(entry.id)}
                  className={cn(
                    'flex h-8 w-full items-center gap-2 rounded-sm px-2 text-left text-[13px]',
                    active ? 'bg-primary-soft text-foreground' : 'hover:bg-surface-2',
                  )}
                >
                  <span className="grid h-5 w-5 shrink-0 place-items-center rounded-full bg-surface-2 text-[10px] font-semibold text-muted-foreground">
                    {(entry.display_name || '?').slice(0, 1).toUpperCase()}
                  </span>
                  <span className="min-w-0 flex-1 truncate">{entry.display_name}</span>
                  {active ? <Check className="h-3.5 w-3.5 text-primary-text" /> : null}
                </button>
              )
            })
          ) : (
            <p className="px-2 py-3 text-[12px] text-muted-foreground">{t('chat.dm.empty')}</p>
          )}
        </div>
        {selected.length > 1 ? (
          <p className="flex items-center gap-1 text-[11px] text-muted-foreground">
            <Users className="h-3 w-3" />
            {t('chat.dm.groupHint')}
          </p>
        ) : null}
      </div>
    </Modal>
  )
}
