import { defineConfig } from 'vite'
import vue from '@vitejs/plugin-vue'
import { resolve } from 'node:path'
import { cpSync, mkdirSync, readFileSync } from 'node:fs'
const resources = ['cmaps', 'standard_fonts', 'wasm', 'iccs']
export default defineConfig(({ mode }) => ({
  publicDir: mode === 'android' ? false : 'public',
  plugins: [
    vue(),
    {
      name: 'pdf-resources',
      buildStart() {
        if (mode === 'android') {
          this.emitFile({
            type: 'asset',
            fileName: 'NotoSansSC-OFL.txt',
            source: readFileSync('node_modules/@expo-google-fonts/noto-sans-sc/LICENSE_FONT'),
          })
          return
        }
        mkdirSync('public/pdf', { recursive: true })
        cpSync(
          'node_modules/@expo-google-fonts/noto-sans-sc/LICENSE_FONT',
          'public/pdf/NotoSansSC-OFL.txt',
        )
        for (const dir of resources)
          cpSync(`node_modules/pdfjs-dist/${dir}`, `public/pdf/${dir}`, {
            recursive: true,
          })
      },
    },
  ],
  resolve: {
    alias: [
      {
        find: '@host',
        replacement: resolve('src', mode === 'desktop' ? 'desktop.ts' : 'browser.ts'),
      },
      // WebView 133 lacks Uint8Array.toHex used by the default PDF.js worker.
      ...(mode === 'android'
        ? [
            {
              find: /^pdfjs-dist$/,
              replacement: 'pdfjs-dist/legacy/build/pdf.mjs',
            },
            {
              find: 'pdfjs-dist/build',
              replacement: 'pdfjs-dist/legacy/build',
            },
          ]
        : []),
    ],
  },
  server: { port: 5173, strictPort: true },
  build: {
    rollupOptions: mode === 'android' ? { input: 'layout.html' } : undefined,
    target: 'es2022',
    outDir: mode === 'desktop' ? 'dist-desktop' : 'dist',
  },
}))
