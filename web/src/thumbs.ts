import { renderPage, type Pdf } from './pdf'

import type { Source } from './types'

const MAX_CACHE = 24
const cache = new Map<string, HTMLCanvasElement>()

type Job = {
  docId: string
  key: string
  pdf: Pdf | (() => Promise<Pdf>)
  pageIndex: number
  source?: Source
  width: number
  rotation: number
  signal: AbortSignal
  resolve: (canvas: HTMLCanvasElement) => void
  reject: (err: unknown) => void
}

const queue: Job[] = []
let running = false
let generation = new AbortController()

function putCache(key: string, canvas: HTMLCanvasElement) {
  if (cache.has(key)) {
    cache.delete(key)
  } else if (cache.size >= MAX_CACHE) {
    const oldest = cache.keys().next().value
    if (oldest !== undefined) {
      const evicted = cache.get(oldest)
      cache.delete(oldest)
      if (evicted) {
        evicted.width = 0
        evicted.height = 0
      }
    }
  }
  cache.set(key, canvas)
}

export function clearThumbCache() {
  generation.abort()
  generation = new AbortController()
  while (queue.length) {
    queue.shift()!.reject(new DOMException('Aborted', 'AbortError'))
  }
  for (const c of cache.values()) {
    c.width = 0
    c.height = 0
  }
  cache.clear()
}

async function pump() {
  if (running) return
  running = true
  let opened: { id: string; pdf: Pdf } | undefined
  try {
    while (queue.length) {
      const job = queue.shift()!
      if (job.signal.aborted) {
        job.reject(new DOMException('Aborted', 'AbortError'))
        continue
      }
      const hit = cache.get(job.key)
      if (hit) {
        putCache(job.key, hit)
        job.resolve(hit)
        continue
      }
      const offscreen = document.createElement('canvas')
      try {
        let pdf = job.pdf
        if (typeof pdf === 'function') {
          if (opened?.id !== job.docId) {
            await opened?.pdf.loadingTask.destroy()
            opened = undefined
            opened = { id: job.docId, pdf: await pdf() }
          }
          pdf = opened.pdf
        }
        await renderPage(pdf, job.pageIndex, job.width, offscreen, job.signal, job.rotation, job.source)
        if (job.signal.aborted) {
          offscreen.width = 0
          offscreen.height = 0
          job.reject(new DOMException('Aborted', 'AbortError'))
          continue
        }
        putCache(job.key, offscreen)
        job.resolve(offscreen)
      } catch (e) {
        offscreen.width = 0
        offscreen.height = 0
        job.reject(e)
      }
    }
  } finally {
    running = false
    await opened?.pdf.loadingTask.destroy()
  }
}

export function requestPdfThumb(
  docId: string,
  pdf: Job['pdf'],
  pageIndex: number,
  width: number,
  rotation: number,
  signal: AbortSignal,
  source?: Source,
): Promise<HTMLCanvasElement> {
  const key = `${docId}:${pageIndex}:${rotation}:${width}:${JSON.stringify(source)}`
  const hit = cache.get(key)
  if (hit) {
    putCache(key, hit)
    return Promise.resolve(hit)
  }
  signal = AbortSignal.any([signal, generation.signal])
  return new Promise((resolve, reject) => {
    if (signal.aborted) {
      reject(new DOMException('Aborted', 'AbortError'))
      return
    }
    const job: Job = { docId, key, pdf, pageIndex, source, width, rotation, signal, resolve, reject }
    signal.addEventListener(
      'abort',
      () => {
        const idx = queue.indexOf(job)
        if (idx !== -1) {
          queue.splice(idx, 1)
          reject(new DOMException('Aborted', 'AbortError'))
        }
      },
      { once: true },
    )
    queue.push(job)
    void pump()
  })
}
