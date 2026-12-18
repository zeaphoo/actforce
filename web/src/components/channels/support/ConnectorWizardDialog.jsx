import { useEffect, useState } from 'react'
import { Loader2 } from 'lucide-react'
import { Button } from '../../ui/button'
import { Input, Select } from '../../ui/input'
import { Modal } from '../../ui/modal'
import { useI18n } from '../../../lib/i18n'
import { toast } from '../../Toast'

function emptyForm(direction) {
  return {
    displayName: '',
    fromAddress: '',
    imapHost: '',
    imapPort: '993',
    imapTls: 'implicit',
    smtpHost: '',
    smtpPort: '587',
    smtpTls: 'starttls',
    username: '',
    imapPassword: '',
    smtpPassword: '',
    direction,
  }
}

function Field({ label, hint, children }) {
  return (
    <label className="block">
      <span className="text-[12px] font-medium text-foreground">{label}</span>
      <div className="mt-1">{children}</div>
      {hint ? <p className="mt-1 text-[11px] leading-4 text-muted-foreground">{hint}</p> : null}
    </label>
  )
}

export function ConnectorWizardDialog({ open, direction = 'inbound', onClose, onSubmit }) {
  const { t } = useI18n()
  const inbound = direction !== 'outbound'
  const [form, setForm] = useState(() => emptyForm(direction))
  const [adding, setAdding] = useState(false)

  useEffect(() => {
    if (!open) return
    setForm(emptyForm(direction))
  }, [open, direction])

  function setField(key, value) {
    setForm((current) => ({ ...current, [key]: value }))
  }

  function handleClose() {
    if (adding) return
    setForm(emptyForm(direction))
    onClose?.()
  }

  async function submit() {
    if (adding) return
    const required = inbound
      ? [form.imapHost, form.username, form.imapPassword]
      : [form.smtpHost, form.fromAddress, form.username, form.smtpPassword]
    if (required.some((value) => !String(value).trim())) {
      toast.error(t('chat.support.connectorRequired'))
      return
    }
    setAdding(true)
    try {
      await onSubmit?.(form)
      setForm(emptyForm(direction))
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
      title={inbound ? t('chat.support.newInboundConnector') : t('chat.support.newOutboundConnector')}
      width="max-w-md"
      footer={
        <>
          <Button variant="secondary" onClick={handleClose} disabled={adding}>
            {t('common.cancel')}
          </Button>
          <Button onClick={() => void submit()} disabled={adding}>
            {adding ? <Loader2 className="h-4 w-4 animate-spin" /> : null}
            {inbound ? t('chat.support.addInboundMailbox') : t('chat.support.addOutboundMailbox')}
          </Button>
        </>
      }
    >
      <div className="max-h-[68vh] space-y-4 overflow-y-auto pr-1">
        <p className="rounded-md bg-surface-2/60 px-2.5 py-2 text-[11px] leading-4 text-muted-foreground">
          {inbound
            ? t('chat.support.inboundConnectorFormHint')
            : t('chat.support.outboundConnectorFormHint')}
        </p>

        <Field label={t('chat.support.displayName')} hint={t('chat.support.displayNameHint')}>
          <Input
            placeholder={inbound ? t('chat.support.displayNameInboundPlaceholder') : t('chat.support.displayNameOutboundPlaceholder')}
            value={form.displayName}
            onChange={(event) => setField('displayName', event.target.value)}
          />
        </Field>

        <Field
          label={inbound ? t('chat.support.receiveAddress') : t('chat.support.fromAddress')}
          hint={inbound ? t('chat.support.receiveAddressHint') : t('chat.support.fromAddressHint')}
        >
          <Input
            placeholder="support@example.com"
            value={form.fromAddress}
            onChange={(event) => setField('fromAddress', event.target.value)}
          />
        </Field>

        {inbound ? (
          <>
            <Field label={t('chat.support.imapHostLabel')} hint={t('chat.support.imapHostHint')}>
              <Input
                placeholder="imap.example.com"
                value={form.imapHost}
                onChange={(event) => setField('imapHost', event.target.value)}
              />
            </Field>
            <Field label={t('chat.support.imapPort')} hint={t('chat.support.imapPortHint')}>
              <Input
                inputMode="numeric"
                placeholder="993"
                value={form.imapPort}
                onChange={(event) => setField('imapPort', event.target.value)}
              />
            </Field>
          </>
        ) : (
          <>
            <Field label={t('chat.support.smtpHostLabel')} hint={t('chat.support.smtpHostHint')}>
              <Input
                placeholder="smtp.example.com"
                value={form.smtpHost}
                onChange={(event) => setField('smtpHost', event.target.value)}
              />
            </Field>
            <Field label={t('chat.support.smtpPort')} hint={t('chat.support.smtpPortHint')}>
              <Input
                inputMode="numeric"
                placeholder="587"
                value={form.smtpPort}
                onChange={(event) => setField('smtpPort', event.target.value)}
              />
            </Field>
          </>
        )}

        <Field label={t('chat.support.username')} hint={t('chat.support.usernameHint')}>
          <Input
            placeholder="support@example.com"
            value={form.username}
            onChange={(event) => setField('username', event.target.value)}
          />
        </Field>

        <Field
          label={inbound ? t('chat.support.imapTlsLabel') : t('chat.support.smtpTlsLabel')}
          hint={inbound ? t('chat.support.imapTlsHint') : t('chat.support.smtpTlsHint')}
        >
          {inbound ? (
            <Select
              className="h-9"
              value={form.imapTls}
              onChange={(event) => setField('imapTls', event.target.value)}
            >
              <option value="implicit">{t('chat.support.imapTlsImplicit')}</option>
              <option value="starttls">{t('chat.support.imapTlsStarttls')}</option>
            </Select>
          ) : (
            <Select
              className="h-9"
              value={form.smtpTls}
              onChange={(event) => setField('smtpTls', event.target.value)}
            >
              <option value="starttls">{t('chat.support.smtpTlsStarttls')}</option>
              <option value="implicit">{t('chat.support.smtpTlsImplicit')}</option>
            </Select>
          )}
        </Field>

        <Field
          label={inbound ? t('chat.support.imapPassword') : t('chat.support.smtpPassword')}
          hint={t('chat.support.passwordHint')}
        >
          <Input
            type="password"
            placeholder={inbound ? 'IMAP 密码 / 授权码' : 'SMTP 密码 / 授权码'}
            value={inbound ? form.imapPassword : form.smtpPassword}
            onChange={(event) =>
              setField(inbound ? 'imapPassword' : 'smtpPassword', event.target.value)
            }
          />
        </Field>

        <p className="text-[11px] leading-4 text-muted-foreground">
          {t('chat.support.connectorHint')}
        </p>
      </div>
    </Modal>
  )
}
