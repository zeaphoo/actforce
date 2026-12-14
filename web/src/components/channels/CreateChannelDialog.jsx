import { useEffect, useState } from 'react'
import { Hash } from 'lucide-react'
import { Button } from '../ui/button'
import { Input } from '../ui/input'
import { Modal } from '../ui/modal'
import { useI18n } from '../../lib/i18n'
import { toast } from '../Toast'

const DEFAULT_KIND = 'chat'

export function CreateChannelDialog({ open, onClose, kinds = [], onCreate }) {
  const { t } = useI18n()
  const [name, setName] = useState('')
  const [kind, setKind] = useState(DEFAULT_KIND)
  const [busy, setBusy] = useState(false)

  useEffect(() => {
    if (!open) return
    setName('')
    setKind(DEFAULT_KIND)
    setBusy(false)
  }, [open])

  const available = Array.isArray(kinds) ? kinds : []

  async function submit(event) {
    event?.preventDefault()
    const trimmed = name.trim()
    if (!trimmed || busy) return
    setBusy(true)
    try {
      await onCreate({ name: trimmed, kind })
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
      title={t('channels.newChannel')}
      footer={
        <div className="flex justify-end gap-2">
          <Button variant="secondary" onClick={onClose}>
            {t('channels.cancel')}
          </Button>
          <Button onClick={submit} disabled={!name.trim() || busy}>
            {t('channels.create')}
          </Button>
        </div>
      }
    >
      <form className="space-y-3 p-4" onSubmit={submit}>
        <label className="block text-[12px] text-muted-foreground">
          {t('channels.name')}
          <div className="mt-1 flex items-center gap-2">
            <Hash className="h-4 w-4 shrink-0 text-muted-foreground" />
            <Input autoFocus value={name} onChange={(event) => setName(event.target.value)} />
          </div>
        </label>
        <label className="block text-[12px] text-muted-foreground">
          {t('channels.kind')}
          <select
            value={kind}
            onChange={(event) => setKind(event.target.value)}
            className="mt-1 h-8 w-full rounded-md border border-input bg-background px-2 text-[13px] text-foreground"
          >
            {available
              .filter((entry) => entry.kind !== 'dm' && entry.kind !== 'group_dm')
              .map((entry) => (
                <option key={entry.kind} value={entry.kind}>
                  {entry.kind}
                </option>
              ))}
          </select>
        </label>
      </form>
    </Modal>
  )
}
