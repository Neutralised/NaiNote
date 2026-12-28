// Only explicit user actions may launch links. Relative URLs never resolve against the app origin.
export function externalLink(value: unknown): string | undefined {
  if (
    typeof value !== 'string' ||
    !/^(https?:\/\/|mailto:)/i.test(value) ||
    /[\s\x00-\x1f\x7f-\x9f"\\<>`]|%0[ad]/i.test(value)
  )
    return
  try {
    const url = new URL(value)
    if (url.protocol === 'mailto:' ? !url.pathname : !url.hostname || url.username || url.password)
      return
    return url.href
  } catch {
    return
  }
}

export async function openExternal(target: string) {
  const url = externalLink(target)
  if (!url) return
  if (import.meta.env.MODE === 'desktop') {
    const { invoke } = await import('@tauri-apps/api/core')
    await invoke('open_external', { url })
  } else {
    window.open(url, '_blank', 'noopener,noreferrer')
  }
}
