import useUiStore from '../../lib/uiStore'

/** Image block shared by the final answer and process details. */
export function BlockImage({ block }) {
  const openArtifact = useUiStore((state) => state.openArtifact)
  const source = block?.source && typeof block.source === 'object' ? block.source : null
  const url = source?.url || block?.url
    || (source?.data
      ? `data:${source.media_type || source.mediaType || block.mediaType || block.mimeType || 'image/png'};base64,${source.data}`
      : null)
  if (!url) return null
  const mime = source?.media_type || source?.mediaType || block.mediaType || block.mimeType || 'image/png'
  return (
    <button
      type="button"
      onClick={() => openArtifact({ name: block.name || 'image', url, mime, kind: 'image' })}
      className="my-1 block max-w-full overflow-hidden rounded-lg border border-border bg-surface-1"
    >
      <img src={url} alt={block.name || 'image'} className="max-h-[420px] max-w-full object-contain" />
    </button>
  )
}

export default BlockImage
