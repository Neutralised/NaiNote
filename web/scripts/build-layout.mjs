import { build } from 'esbuild'
import { copyFile } from 'node:fs/promises'
import { resolve } from 'node:path'
const dir = resolve('../target/pdf-layout')
await build({
  entryPoints: ['scripts/pdf-layout.mjs'],
  alias: { pdfkit: resolve('node_modules/pdfkit/js/pdfkit.standalone.js') },
  platform: 'node',
  bundle: true,
  outfile: dir + '/layout.cjs',
  define: { 'import.meta.env.MODE': '"server"' },
})
for (const [pkg, name] of [
  ['noto-sans-sc', 'NotoSansSC'],
  ['roboto-mono', 'RobotoMono'],
  ['noto-emoji', 'NotoEmoji'],
]) {
  await copyFile(`node_modules/@expo-google-fonts/${pkg}/LICENSE_FONT`, `${dir}/${name}-LICENSE`)
  await copyFile(
    `node_modules/@expo-google-fonts/${pkg}/400Regular/${name}_400Regular.ttf`,
    `${dir}/${name}.ttf`,
  )
}
await copyFile('node_modules/mathjax-full/LICENSE', `${dir}/MathJax-LICENSE`)
