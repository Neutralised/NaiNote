import { readFileSync } from 'node:fs'
import { imageSize, inkSize, layout } from '../src/chapter'
import { mathFonts } from './math-fonts.mjs'
const fonts = ['NotoSansSC', 'RobotoMono', 'NotoEmoji'].map((name) =>
  readFileSync(`${__dirname}/${name}.ttf`),
)
async function render({ blocks, images, size, reflow, targets }) {
  const result = await layout(blocks, ...fonts, {
    collectNavigation: true,
    targets: new Set(targets),
    size,
    reflow,
    ...mathFonts(),
    async picture({ style }) {
      if (!style.source) return inkSize(style.height)
      const [width, height] = images[style.source.hash]
      return reflow ? { width, height } : imageSize(width, height)
    },
  })
  const metadata = Buffer.from(
    JSON.stringify({
      links: result.links,
      anchors: result.anchors,
      pictures: result.pictures,
      headings: result.headings,
    }),
  )
  for (const part of [metadata, Buffer.from(result.pdf)]) {
    const prefix = Buffer.alloc(4)
    prefix.writeUInt32BE(part.length)
    process.stdout.write(prefix)
    await new Promise((resolve, reject) =>
      process.stdout.write(part, (e) => (e ? reject(e) : resolve())),
    )
  }
}
async function main() {
  let prefix = Buffer.alloc(4),
    frame = prefix,
    used = 0
  for await (const input of process.stdin) {
    let start = 0
    while (start < input.length) {
      const n = input.copy(frame, used, start)
      used += n
      start += n
      if (used !== frame.length) continue
      if (frame === prefix) {
        const n = prefix.readUInt32BE()
        if (!n || n > 64 * 1024 * 1024) throw Error('invalid size')
        frame = Buffer.allocUnsafe(n)
      } else {
        await render(JSON.parse(frame.toString()))
        frame = prefix
      }
      used = 0
    }
  }
}
main().catch((error) => {
  // Do not include exception messages, note text or local paths.
  const location = error?.stack?.match(/\bat [^\n]*layout\.cjs:(\d+:\d+)/)?.[1]
  const kind = error instanceof TypeError ? 'TypeError' : error instanceof RangeError ? 'RangeError' : 'Error'
  console.error('layout failed', kind, location ?? '-')
  process.exitCode = 1
  process.stdin.destroy()
})
