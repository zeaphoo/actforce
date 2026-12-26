import { useEffect, useId, useState } from 'react'
import { Check, Hash, LifeBuoy, Target } from 'lucide-react'
import { Button } from '../ui/button'
import { Modal } from '../ui/modal'
import { ChannelIconPicker } from './ChannelIconPicker'
import { useI18n } from '../../lib/i18n'
import { cn } from '../../lib/utils'

const DEFAULT_KIND = 'chat'
const CREATE_KIND_ORDER = ['chat', 'work', 'support']
const KIND_META = {
  chat: {
    icon: Hash,
    labelKey: 'channels.kindChat',
    descriptionKey: 'channels.kindChatDesc',
  },
  work: {
    icon: Target,
    labelKey: 'channels.kindWork',
    descriptionKey: 'channels.kindWorkDesc',
  },
  support: {
    icon: LifeBuoy,
    labelKey: 'channels.kindSupport',
    descriptionKey: 'channels.kindSupportDesc',
  },
}

export function CreateChannelDialog({ open, onClose, kinds = [], onCreate }) {
  const { t } = useI18n()
  const nameId = useId()
  const [name, setName] = useState('')
  const [icon, setIcon] = useState('')
  const [iconColor, setIconColor] = useState('')
  const [kind, setKind] = useState(DEFAULT_KIND)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')

  useEffect(() => {
    if (!open) return
    setName('')
    setIcon('')
    setIconColor('')
    setKind(DEFAULT_KIND)
    setBusy(false)
    setError('')
  }, [open])

  const available = Array.isArray(kinds) ? kinds : []
  const availableKinds = new Set(available.map((entry) => entry?.kind).filter(Boolean))
  // Never render an empty type picker: if kinds are still loading (or the
  // request failed), fall back to the built-in createable kinds.
  const options = CREATE_KIND_ORDER.filter(
    (id) => availableKinds.size === 0 || availableKinds.has(id),
  )
  const optionsKey = options.join(',')

  useEffect(() => {
    if (options.length && !options.includes(kind)) setKind(options[0])
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [kind, optionsKey])

  async function submit(event) {
    event?.preventDefault()
    const trimmed = name.trim()
    if (!trimmed || busy) return
    setBusy(true)
    setError('')
    try {
      await onCreate({ name: trimmed, kind, icon: icon || null, icon_color: iconColor || null })
      onClose()
    } catch (err) {
      setError(err?.message || t('channels.createFailed'))
    } finally {
      setBusy(false)
    }
  }

  return (
    <Modal
      open={open}
      onClose={onClose}
      title={t('channels.newChannel')}
      description={t('channels.newChannelDesc')}
      footer={
        <>
          <Button variant="secondary" onClick={onClose}>
            {t('channels.cancel')}
          </Button>
          <Button onClick={submit} disabled={!name.trim() || busy}>
            {busy ? t('channels.creating') : t('channels.create')}
          </Button>
        </>
      }
    >
      <form className="space-y-4" onSubmit={submit}>
        <div>
          <label
            htmlFor={nameId}
            className="block text-[12px] font-medium text-foreground"
          >
            {t('channels.name')}
          </label>
          <div className="mt-1.5 flex h-9 items-center rounded-md border border-input bg-background px-2.5 transition-[border-color,box-shadow] duration-150 focus-within:border-primary focus-within:ring-2 focus-within:ring-primary/15">
            <Hash className="mr-1.5 h-4 w-4 shrink-0 text-muted-foreground" />
            <input
              id={nameId}
              autoFocus
              value={name}
              onChange={(event) => {
                setName(event.target.value)
                if (error) setError('')
              }}
              placeholder={t('channels.namePlaceholder')}
              className="h-full min-w-0 flex-1 bg-transparent text-[13px] text-foreground outline-none placeholder:text-muted-foreground/70"
            />
          </div>
        </div>

        <div className="flex items-center justify-between gap-3">
          <span className="text-[12px] font-medium text-foreground">
            {t('channels.iconPicker.title')}
          </span>
          <ChannelIconPicker
            kind={kind}
            value={icon}
            color={iconColor}
            onChange={setIcon}
            onColorChange={setIconColor}
            align="end"
          />
        </div>

        <div>
          <span
            id={`${nameId}-kind-label`}
            className="block text-[12px] font-medium text-foreground"
          >
            {t('channels.kind')}
          </span>
          <div
            role="radiogroup"
            aria-labelledby={`${nameId}-kind-label`}
            className="mt-1.5 grid max-h-[min(340px,45vh)] gap-2 overflow-y-auto pr-0.5"
          >
            {options.map((option) => {
              const meta = KIND_META[option]
              if (!meta) return null
              const Icon = meta.icon
              const selected = kind === option
              return (
                <button
                  key={option}
                  type="button"
                  role="radio"
                  aria-checked={selected}
                  onClick={() => setKind(option)}
                  className={cn(
                    'flex items-start gap-2.5 rounded-lg border p-3 text-left transition-colors',
                    selected
                      ? 'border-primary bg-primary-soft'
                      : 'border-border bg-background hover:border-border-strong hover:bg-surface-1',
                  )}
                >
                  <span
                    className={cn(
                      'grid h-8 w-8 shrink-0 place-items-center rounded-md',
                      selected
                        ? 'bg-card text-primary-text'
                        : 'bg-surface-2 text-muted-foreground',
                    )}
                  >
                    <Icon className="h-4 w-4" />
                  </span>
                  <span className="min-w-0 flex-1">
                    <span className="flex items-center gap-1.5">
                      <span className="truncate text-[13px] font-medium text-foreground">
                        {t(meta.labelKey)}
                      </span>
                      {selected ? (
                        <Check className="ml-auto h-3.5 w-3.5 shrink-0 text-primary-text" />
                      ) : null}
                    </span>
                    <span className="mt-0.5 block text-[11px] leading-4 text-muted-foreground">
                      {t(meta.descriptionKey)}
                    </span>
                  </span>
                </button>
              )
            })}
          </div>
        </div>

        {error ? (
          <p role="alert" className="text-[12px] text-destructive">
            {error}
          </p>
        ) : null}
      </form>
    </Modal>
  )
}
