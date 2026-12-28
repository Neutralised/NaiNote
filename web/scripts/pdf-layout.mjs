import { readFileSync } from 'node:fs'
import { layout } from '../src/chapter'
import { mathFonts } from './math-fonts.mjs'
const fonts = ['NotoSansSC', 'RobotoMono', 'NotoEmoji'].map((name) =>
  readFileSync(`${__dirname}/${name}.ttf`),
)
async function render({ blocks, images, size, reflow }) {
  const result = await layout(blocks, ...fonts, {
    size,
    reflow,
    ...mathFonts(),
    async picture({ style }) {
      if (!style.source) {
        const pixels = Math.min(1200, Math.floor(4096 / style.height))
        return { width: pixels, height: Math.round(pixels * style.height) }
      }
      const [w, h] = images[style.source.hash],
        scale = reflow ? 1 : Math.min(1, 1800 / Math.max(w, h))
      return {
        width: Math.max(1, Math.round(w * scale)),
        height: Math.max(1, Math.round(h * scale)),
      }
    },
  })
  const metadata = Buffer.from(
    JSON.stringify({ links: result.links, anchors: result.anchors, pictures: result.pictures }),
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
main().catch(() => {
  console.error('layout failed')
  process.exitCode = 1
  process.stdin.destroy()
})
