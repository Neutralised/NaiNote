import { layoutChapter } from './layout'

declare const NativeLayout: {
  append(chunk: string): boolean
  finish(count: number, warnings: number): void
  fail(message: string): void
}
async function publish() {
  const blocks = await (await fetch('/chapter')).json()
  const result = await layoutChapter(
    blocks,
    async (key) => {
      const response = await fetch('/images/' + key)
      if (!response.ok) throw Error('图片原件不可用')
      return response.arrayBuffer()
    },
    new AbortController().signal,
  )
  const bytes = new Uint8Array(result.pdf)
  for (let i = 0; i < bytes.length; i += 32768) {
    if (!NativeLayout.append(btoa(String.fromCharCode(...bytes.subarray(i, i + 32768)))))
      throw Error('无法保存排版文件，请检查剩余空间和文件大小')
  }
  NativeLayout.finish(result.count, result.warnings)
}
void publish().catch((e) => NativeLayout.fail(String(e)))
