import { renderThumb, type Pdf } from './pdf'

const MAX_CACHE = 24
const cache = new Map<string, HTMLCanvasElement>()

type Job = {
  gen: number
  key: string
  pdf: Pdf
  pageIndex: number
  width: number
  rotation: number
  signal: AbortSignal
  resolve: (canvas: HTMLCanvasElement) => void
  reject: (err: unknown) => void
}

const queue: Job[] = []
let running = false
let generation = 0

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
  generation++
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
  try {
    while (queue.length) {
      const job = queue.shift()!
      if (job.signal.aborted || job.gen !== generation) {
        job.reject(new DOMException('Aborted', 'AbortError'))
        continue
      }
      const hit = cache.get(job.key)
      if (hit && hit.width > 0 && hit.height > 0) {
        putCache(job.key, hit)
        job.resolve(hit)
        continue
      }
      const offscreen = document.createElement('canvas')
      try {
        await renderThumb(job.pdf, job.pageIndex, job.width, offscreen, job.signal, job.rotation)
        if (job.signal.aborted || job.gen !== generation) {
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
  }
}

export function requestPdfThumb(
  docId: string,
  pdf: Pdf,
  pageIndex: number,
  width: number,
  rotation: number,
  signal: AbortSignal,
): Promise<HTMLCanvasElement> {
  const key = `${docId}:${pageIndex}:${rotation}:${width}`
  const hit = cache.get(key)
  if (hit && hit.width > 0 && hit.height > 0) {
    putCache(key, hit)
    return Promise.resolve(hit)
  }
  const gen = generation
  return new Promise((resolve, reject) => {
    if (signal.aborted) {
      reject(new DOMException('Aborted', 'AbortError'))
      return
    }
    const job: Job = { gen, key, pdf, pageIndex, width, rotation, signal, resolve, reject }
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
