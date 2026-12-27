import emojiUrl from '@expo-google-fonts/noto-emoji/400Regular/NotoEmoji_400Regular.ttf?url'
import monoUrl from '@expo-google-fonts/roboto-mono/400Regular/RobotoMono_400Regular.ttf?url'
import fontUrl from '@expo-google-fonts/noto-sans-sc/400Regular/NotoSansSC_400Regular.ttf?url'
import type { Paragraph, Client } from './types'
import { toRaw } from 'vue'

export async function layoutChapter(
  blocks: Paragraph[],
  image: Client['image'],
  signal: AbortSignal,
) {
  async function loadFont(url: string) {
    const response = await fetch(url, { signal })
    if (!response.ok) throw Error('离线字体不可用')
    return response.arrayBuffer()
  }
  const [font, mono, emoji] = await Promise.all([
    loadFont(fontUrl),
    blocks.some((b) => b.kind === 'codeBlock') ? loadFont(monoUrl) : undefined,
    blocks.some(b => b.emoji) ? loadFont(emojiUrl) : undefined,
  ])
  if (signal.aborted) throw signal.reason
  const worker = new Worker(new URL('./layout.worker.ts', import.meta.url), {
    type: 'module',
  })
  let cancel: () => void
  try {
    return await new Promise<{ pdf: ArrayBuffer; warnings: number; count: number }>(
      (resolve, reject) => {
        cancel = () => reject(signal.reason)
        signal.addEventListener('abort', cancel)
        worker.onerror = (e) => reject(Error(e.message || '请更新浏览器或系统 WebView 后重试'))
        worker.onmessage = async ({ data }) => {
          if (data.error) return reject(Error(data.error))
          if (!data.image) return resolve(data)
          try {
            const bytes = await image(data.image)
            if (!signal.aborted) worker.postMessage(bytes, [bytes])
          } catch {
            reject(Error('图片原件不可用，请恢复后再试'))
          }
        }
        worker.postMessage({ blocks: toRaw(blocks), font, mono, emoji }, [font,mono,emoji].filter((b): b is ArrayBuffer => !!b))
      },
    )
  } finally {
    signal.removeEventListener('abort', cancel!)
    worker.terminate()
  }
}
