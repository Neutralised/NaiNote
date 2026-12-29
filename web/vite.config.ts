import { defineConfig } from 'vite'
import vue from '@vitejs/plugin-vue'
import { resolve } from 'node:path'
import { cpSync, rmSync, mkdirSync, readFileSync } from 'node:fs'
const resources = ['cmaps', 'standard_fonts', 'wasm', 'iccs']
export default defineConfig(({ mode }) => ({
  publicDir: mode === 'android' ? false : 'public',
  plugins: [
    vue(),
    {
      name: 'pdf-resources',
      buildStart() {
        this.emitFile({
          type: 'asset',
          fileName: 'RobotoMono-OFL.txt',
          source: readFileSync('node_modules/@expo-google-fonts/roboto-mono/LICENSE_FONT'),
        })
        this.emitFile({
          type: 'asset',
          fileName: 'NotoEmoji-OFL.txt',
          source: readFileSync('node_modules/@expo-google-fonts/noto-emoji/LICENSE_FONT'),
        })
        if (mode === 'android') {
          this.emitFile({
            type: 'asset',
            fileName: 'NotoSansSC-OFL.txt',
            source: readFileSync('node_modules/@expo-google-fonts/noto-sans-sc/LICENSE_FONT'),
          })
          return
        }
        rmSync('public/pdf', { recursive: true, force: true })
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
    ],
  },
  server: {
    port: 5173,
    strictPort: true,
    proxy: {
      '/api/v1': 'http://127.0.0.1:3000',
      '/ws/v1': { target: 'ws://127.0.0.1:3000', ws: true },
    },
  },
  build: {
    rollupOptions: mode === 'android' ? { input: ['layout.html','editor.html'] } : undefined,
    target: 'es2022',
    outDir: mode === 'desktop' ? 'dist-desktop' : 'dist',
  },
}))
