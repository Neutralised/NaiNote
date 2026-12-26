import { defineConfig } from 'vite'
import vue from '@vitejs/plugin-vue'
import { resolve } from 'node:path'
import { cpSync, mkdirSync } from 'node:fs'
const resources = ['cmaps', 'standard_fonts', 'wasm', 'iccs']
export default defineConfig(({ mode }) => ({
  plugins: [
    vue(),
    {
      name: 'pdf-resources',
      buildStart() {
        mkdirSync('public/pdf', { recursive: true })
        for (const dir of resources)
          cpSync(`node_modules/pdfjs-dist/${dir}`, `public/pdf/${dir}`, { recursive: true })
      },
    },
  ],
  resolve: { alias: { '@host': resolve('src', mode === 'desktop' ? 'desktop.ts' : 'browser.ts') } },
  server: { port: 5173, strictPort: true },
  build: { target: 'es2022', outDir: mode === 'desktop' ? 'dist-desktop' : 'dist' },
}))
