import { layout } from './chapter'
import type { Paragraph } from './types'
import { buildStroke, draw, pageSpace } from './ink'

async function picture(b: Paragraph) {
  const source = b.style.source
  if (!source) {
    if (!b.style.height) throw Error('无法排版未知块')
    const pixels = Math.min(1200, Math.floor(4096 / b.style.height))
    const canvas = new OffscreenCanvas(pixels, Math.round(pixels * b.style.height))
    draw(
      canvas as unknown as HTMLCanvasElement,
      (b.ink ?? []).map((s) => buildStroke(s)),
      pageSpace(b.style.height),
    )
    return { canvas, jpeg: false }
  }
  const bytes = await new Promise<ArrayBuffer>((resolve) => {
    self.onmessage = (e) => resolve(e.data)
    self.postMessage({ image: source.hash })
  })
  // Let the decoder apply EXIF orientation before determining the aspect ratio.
  const bitmap = await createImageBitmap(new Blob([bytes]))
  try {
    const scale = Math.min(1, 1800 / Math.max(bitmap.width, bitmap.height))
    const canvas = new OffscreenCanvas(
      Math.max(1, Math.round(bitmap.width * scale)),
      Math.max(1, Math.round(bitmap.height * scale)),
    )
    canvas.getContext('2d')!.drawImage(bitmap, 0, 0, canvas.width, canvas.height)
    const header = new Uint8Array(bytes)
    return { canvas, jpeg: header[0] === 0xff && header[1] === 0xd8 }
  } finally {
    bitmap.close()
  }
}
self.onmessage = async ({ data }) => {
  try {
    const result = await layout(data.blocks, data.font, data.mono, data.emoji, { picture })
    self.postMessage(result, { transfer: [result.pdf] })
  } catch (error) {
    self.postMessage({ error: String(error) })
  }
}
