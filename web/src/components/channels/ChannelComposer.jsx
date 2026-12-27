import { useRef, useState } from 'react'
import { ChatComposer } from '../Thread'
import * as channelsApi from '../../lib/channels/api'
import { useI18n } from '../../lib/i18n'
import { cn } from '../../lib/utils'
import { toast } from '../Toast'

/**
 * Channel wrapper around the same ChatComposer used by AI threads, so both
 * surfaces share identical visuals, IME handling, draft/history behavior and
 * attachment selection/preview/drag-drop interactions.
 */
export function ChannelComposer({
  channelId,
  disabled = false,
  placeholder,
  onSend,
  errorFallback,
  allowAttachments = true,
  className,
}) {
  const { t } = useI18n()
  const pendingAttachmentsRef = useRef([])
  const clearAttachmentsRef = useRef(null)
  const [busy, setBusy] = useState(false)

  async function handleSend(value) {
    if (busy) return { ok: false, restoredText: value }
    setBusy(true)
    try {
      const pending = pendingAttachmentsRef.current || []
      let attachments = []
      if (pending.length > 0) {
        if (!channelId) throw new Error(t('channels.sendFailed'))
        for (const item of pending) {
          const uploaded = await channelsApi.uploadChannelAttachment(channelId, item.file)
          attachments.push({
            id: uploaded?.id || uploaded?.file_id || undefined,
            filename: uploaded?.filename || uploaded?.file_name || item.name,
            size: uploaded?.size ?? uploaded?.file_size ?? item.size ?? 0,
            url: uploaded?.url,
            content_type: uploaded?.content_type || uploaded?.contentType || item.type || null,
          })
        }
      }
      await onSend(value, attachments)
      clearAttachmentsRef.current?.()
      pendingAttachmentsRef.current = []
      return { ok: true }
    } catch (error) {
      toast.error(error?.message || errorFallback || t('channels.sendFailed'))
      return { ok: false, restoredText: value }
    } finally {
      setBusy(false)
    }
  }

  return (
    <div
      className={cn(
        'w-full shrink-0 bg-background px-3 pb-[max(1rem,env(safe-area-inset-bottom))] pt-3',
        className,
      )}
    >
      <ChatComposer
        onSend={handleSend}
        disabled={disabled}
        isSending={busy}
        placeholder={placeholder}
        allowAttachments={allowAttachments}
        onAttachmentsChange={(list) => { pendingAttachmentsRef.current = list || [] }}
        clearAttachmentsRef={clearAttachmentsRef}
      />
    </div>
  )
}

export default ChannelComposer
