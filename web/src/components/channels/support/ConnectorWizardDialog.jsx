import { useState } from 'react'
import { Loader2 } from 'lucide-react'
import { Button } from '../../ui/button'
import { Input, Select } from '../../ui/input'
import { Modal } from '../../ui/modal'
import { useI18n } from '../../../lib/i18n'
import { toast } from '../../Toast'

const EMPTY_FORM = {
  displayName: '',
  imapHost: '',
  imapPort: '993',
  imapTls: 'implicit',
  smtpHost: '',
  smtpPort: '587',
  smtpTls: 'starttls',
  username: '',
  fromAddress: '',
  imapPassword: '',
  smtpPassword: '',
}

export function ConnectorWizardDialog({ open, onClose, onSubmit }) {
  const { t } = useI18n()
  const [form, setForm] = useState(EMPTY_FORM)
  const [adding, setAdding] = useState(false)

  function setField(key, value) {
    setForm((current) => ({ ...current, [key]: value }))
  }

  function handleClose() {
    if (adding) return
    setForm(EMPTY_FORM)
    onClose?.()
  }

  async function submit() {
    if (adding) return
    const required = [
      form.imapHost,
      form.smtpHost,
      form.username,
      form.fromAddress,
      form.imapPassword,
      form.smtpPassword,
    ]
    if (required.some((value) => !String(value).trim())) {
      toast.error(t('chat.support.connectorRequired'))
      return
    }
    setAdding(true)
    try {
      await onSubmit?.(form)
      setForm(EMPTY_FORM)
      onClose?.()
    } catch (next) {
      toast.error(next.message)
    } finally {
      setAdding(false)
    }
  }

  return (
    <Modal
      open={open}
      onClose={handleClose}
      title={t('chat.support.createNewConnector')}
      width="max-w-lg"
      footer={
        <>
          <Button variant="secondary" onClick={handleClose} disabled={adding}>
            {t('common.cancel')}
          </Button>
          <Button onClick={() => void submit()} disabled={adding}>
            {adding ? <Loader2 className="h-4 w-4 animate-spin" /> : null}
            {t('chat.support.addConnector')}
          </Button>
        </>
      }
    >
      <div className="max-h-[65vh] space-y-3 overflow-y-auto">
        <div className="grid grid-cols-2 gap-2">
          <Input
            placeholder={t('chat.support.displayName')}
            value={form.displayName}
            onChange={(event) => setField('displayName', event.target.value)}
          />
          <Input
            placeholder={t('chat.support.fromAddress')}
            value={form.fromAddress}
            onChange={(event) => setField('fromAddress', event.target.value)}
          />
          <Input
            placeholder="imap.example.com"
            value={form.imapHost}
            onChange={(event) => setField('imapHost', event.target.value)}
          />
          <Input
            placeholder={t('chat.support.imapPort')}
            value={form.imapPort}
            onChange={(event) => setField('imapPort', event.target.value)}
          />
          <Input
            placeholder="smtp.example.com"
            value={form.smtpHost}
            onChange={(event) => setField('smtpHost', event.target.value)}
          />
          <Input
            placeholder={t('chat.support.smtpPort')}
            value={form.smtpPort}
            onChange={(event) => setField('smtpPort', event.target.value)}
          />
          <Input
            placeholder={t('chat.support.username')}
            value={form.username}
            onChange={(event) => setField('username', event.target.value)}
          />
          <div className="grid grid-cols-2 gap-2">
            <Select
              className="h-9"
              value={form.imapTls}
              onChange={(event) => setField('imapTls', event.target.value)}
            >
              <option value="implicit">IMAP implicit</option>
              <option value="starttls">IMAP STARTTLS</option>
            </Select>
            <Select
              className="h-9"
              value={form.smtpTls}
              onChange={(event) => setField('smtpTls', event.target.value)}
            >
              <option value="starttls">SMTP STARTTLS</option>
              <option value="implicit">SMTP implicit</option>
            </Select>
          </div>
          <Input
            type="password"
            placeholder={t('chat.support.imapPassword')}
            value={form.imapPassword}
            onChange={(event) => setField('imapPassword', event.target.value)}
          />
          <Input
            type="password"
            placeholder={t('chat.support.smtpPassword')}
            value={form.smtpPassword}
            onChange={(event) => setField('smtpPassword', event.target.value)}
          />
        </div>
        <p className="text-[11px] text-muted-foreground">{t('chat.support.connectorHint')}</p>
      </div>
    </Modal>
  )
}
