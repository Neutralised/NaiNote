import { AnnotationMode, GlobalWorkerOptions, getDocument, type PDFDocumentProxy, type PDFPageProxy } from 'pdfjs-dist'
import { externalLink } from './links'
import worker from 'pdfjs-dist/build/pdf.worker.min.mjs?url'
import type { Source } from './types'
GlobalWorkerOptions.workerSrc = worker
export type Pdf = PDFDocumentProxy
export const MAX_PDF_BYTES = 200 * 1024 * 1024
export async function loadPdf(bytes: ArrayBuffer) {
  const base = new URL('/pdf/', location.href).href
  return getDocument({
    data: new Uint8Array(bytes),
    cMapUrl: base + 'cmaps/',
    cMapPacked: true,
    standardFontDataUrl: base + 'standard_fonts/',
    wasmUrl: base + 'wasm/',
    iccUrl: base + 'iccs/',
  }).promise
}
export async function inspect(file: File) {
  if (file.size === 0) throw Error('PDF 文件为空')
  if (file.size > MAX_PDF_BYTES) throw Error('PDF 超过 200 MiB 上限')
  const pdf = await loadPdf(await file.arrayBuffer())
  try {
    if (pdf.numPages > 2000) throw Error('单份 PDF 最多支持 2000 页')
    const pages: Source[] = []
    for (let n = 1; n <= pdf.numPages; n++) {
      const page = await pdf.getPage(n)
      pages.push({ bounds: page.view, unit: page.userUnit, rotation: page.rotate })
    }
    return pages
  } finally {
    await pdf.loadingTask.destroy()
  }
}
export type Link = { target: number | string; style: Record<string, string> }
function pageViewport(page: PDFPageProxy, width: number, extraRotation: number) {
  const rotation = (page.rotate + extraRotation) % 360
  const scale = width / page.getViewport({ scale: 1, rotation }).width
  return page.getViewport({ scale, rotation })
}
export async function render(
  pdf: Pdf,
  index: number,
  width: number,
  canvas: HTMLCanvasElement,
  signal: AbortSignal,
  extraRotation = 0,
  source?: Source,
) {
  const { page, viewport } = await renderPage(pdf, index, width, canvas, signal, extraRotation, source)
  const links: Link[] = []
  let warning = false
  for (const a of await page.getAnnotations({ intent: 'display' })) {
    if (a.subtype !== 'Link') {
      if (!a.hasAppearance && a.subtype !== 'Popup' && !(a.annotationFlags & 34)) warning = true
      continue
    }
    let target: number | string
    const url = externalLink(a.url)
    if (url) target = url
    else {
      const dest = typeof a.dest === 'string' ? await pdf.getDestination(a.dest) : a.dest
      if (!dest?.length) continue
      target = typeof dest[0] === 'number' ? dest[0] : await pdf.getPageIndex(dest[0])
    }
    const [x, y] = viewport.convertToViewportPoint(a.rect[0], a.rect[1])
    const [u, v] = viewport.convertToViewportPoint(a.rect[2], a.rect[3])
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
async function requestPage(pdf: Pdf, index: number, signal: AbortSignal, source?: Source) {
  signal.throwIfAborted()
  if (!Number.isInteger(index) || index < 0 || index >= pdf.numPages)
    throw Error(`PDF 页码 ${index + 1} 超出原件范围（共 ${pdf.numPages} 页）`)
  const page = await pdf.getPage(index + 1)
  if (source && (page.rotate !== source.rotation || Math.abs(page.userUnit - source.unit) > 1e-6 ||
    source.bounds.some((value, i) => Math.abs(page.view[i] - value) >= 0.01)))
    throw Error('PDF 页面与记录不符，请补回正确原件')
  return page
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
  source?: Source,
) {
  const page = await requestPage(pdf, index, signal, source)
  const viewport = pageViewport(page, pageWidthPx, extraRotation)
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
export async function renderPage(
  pdf: Pdf,
  index: number,
  width: number,
  canvas: HTMLCanvasElement,
  signal: AbortSignal,
  extraRotation = 0,
  source?: Source,
) {
  const page = await requestPage(pdf, index, signal, source)
  const viewport = pageViewport(page, width, extraRotation)
  signal.throwIfAborted()
  canvas.width = Math.max(1, Math.ceil(viewport.width))
  canvas.height = Math.max(1, Math.ceil(viewport.height))
  const task = page.render({ canvas, viewport, annotationMode: AnnotationMode.ENABLE })
  signal.addEventListener('abort', () => task.cancel(), { once: true })
  await task.promise
  return { page, viewport }
}
