import { AnnotationMode, GlobalWorkerOptions, getDocument, type PDFDocumentProxy } from 'pdfjs-dist'
import worker from 'pdfjs-dist/build/pdf.worker.min.mjs?url'
import type { Source } from './types'
GlobalWorkerOptions.workerSrc = worker
export type Pdf = PDFDocumentProxy
export const MAX_PDF_BYTES = 200 * 1024 * 1024
export async function loadPdf(file: Blob) {
  const base = new URL('/pdf/', location.href).href
  return getDocument({
    data: new Uint8Array(await file.arrayBuffer()),
    cMapUrl: base + 'cmaps/',
    cMapPacked: true,
    standardFontDataUrl: base + 'standard_fonts/',
    wasmUrl: base + 'wasm/',
    iccUrl: base + 'iccs/',
    isEvalSupported: false,
  }).promise
}
export async function inspect(file: File) {
  if (file.size === 0) throw Error('PDF 文件为空')
  if (file.size > MAX_PDF_BYTES) throw Error('PDF 超过 200 MiB 上限')
  const pdf = await loadPdf(file)
  try {
    if (pdf.numPages > 2000) throw Error('单份 PDF 最多支持 2000 页')
    const pages: Source[] = []
    for (let n = 1; n <= pdf.numPages; n++) {
      const page = await pdf.getPage(n)
      pages.push({ bounds: page.view, unit: page.userUnit, rotation: page.rotate })
    }
    return pages
  } finally {
    await pdf.destroy()
  }
}
export type Link = { target: number | string; style: Record<string, string> }
export async function render(
  pdf: Pdf,
  index: number,
  width: number,
  canvas: HTMLCanvasElement,
  signal: AbortSignal,
  extraRotation = 0,
) {
  const page = await pdf.getPage(index + 1)
  const rotation = (page.rotate + extraRotation) % 360
  const base = page.getViewport({ scale: 1, rotation })
  const viewport = page.getViewport({ scale: width / base.width, rotation })
  signal.throwIfAborted()
  canvas.width = Math.ceil(viewport.width)
  canvas.height = Math.ceil(viewport.height)
  const task = page.render({ canvas, viewport, annotationMode: AnnotationMode.ENABLE })
  signal.addEventListener('abort', () => task.cancel(), { once: true })
  await task.promise
  const links: Link[] = []
  let warning = false
  for (const a of await page.getAnnotations({ intent: 'display' })) {
    if (a.subtype !== 'Link') {
      if (!a.hasAppearance && a.subtype !== 'Popup' && !(a.annotationFlags & 34)) warning = true
      continue
    }
    let target: number | string
    if (a.url && /^https?:\/\//i.test(a.url)) target = a.url
    else {
      const dest = typeof a.dest === 'string' ? await pdf.getDestination(a.dest) : a.dest
      if (!dest?.length) continue
      target = typeof dest[0] === 'number' ? dest[0] : await pdf.getPageIndex(dest[0])
    }
    const [x, y, u, v] = viewport.convertToViewportRectangle(a.rect)
    links.push({
      target,
      style: {
        left: `${(100 * Math.min(x, u)) / viewport.width}%`,
        top: `${(100 * Math.min(y, v)) / viewport.height}%`,
        width: `${(100 * Math.abs(x - u)) / viewport.width}%`,
        height: `${(100 * Math.abs(y - v)) / viewport.height}%`,
      },
    })
  }
  return { warning, links }
}
export async function renderCrop(
  pdf: Pdf,
  index: number,
  pageWidthPx: number,
  cropX: number,
  cropY: number,
  cropW: number,
  cropH: number,
  canvas: HTMLCanvasElement,
  signal: AbortSignal,
  extraRotation = 0,
) {
  const page = await pdf.getPage(index + 1)
  const rotation = (page.rotate + extraRotation) % 360
  const scale = pageWidthPx / page.getViewport({ scale: 1, rotation }).width
  const viewport = page.getViewport({ scale, rotation })
  signal.throwIfAborted()
  canvas.width = Math.max(1, Math.ceil(cropW))
  canvas.height = Math.max(1, Math.ceil(cropH))
  const task = page.render({
    canvas,
    viewport,
    transform: [1, 0, 0, 1, -cropX, -cropY],
    annotationMode: AnnotationMode.ENABLE,
  })
  signal.addEventListener('abort', () => task.cancel(), { once: true })
  await task.promise
}
export async function renderThumb(
  pdf: Pdf,
  index: number,
  width: number,
  canvas: HTMLCanvasElement,
  signal: AbortSignal,
  extraRotation = 0,
) {
  const page = await pdf.getPage(index + 1)
  const rotation = (page.rotate + extraRotation) % 360
  const base = page.getViewport({ scale: 1, rotation })
  const viewport = page.getViewport({ scale: width / base.width, rotation })
  signal.throwIfAborted()
  canvas.width = Math.max(1, Math.ceil(viewport.width))
  canvas.height = Math.max(1, Math.ceil(viewport.height))
  const task = page.render({ canvas, viewport, annotationMode: AnnotationMode.ENABLE })
  signal.addEventListener('abort', () => task.cancel(), { once: true })
  await task.promise
}
