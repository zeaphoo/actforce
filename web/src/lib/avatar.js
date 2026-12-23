export const AVATAR_ACCEPT = 'image/png,image/jpeg,image/webp,image/gif'
export const AVATAR_MAX_FILE_BYTES = 8 * 1024 * 1024
export const AVATAR_MAX_DIMENSION = 256

const SUPPORTED_AVATAR_TYPES = new Set([
  'image/png',
  'image/jpeg',
  'image/webp',
  'image/gif',
])

export function isSupportedAvatarFile(file) {
  return Boolean(file && SUPPORTED_AVATAR_TYPES.has(file.type))
}
