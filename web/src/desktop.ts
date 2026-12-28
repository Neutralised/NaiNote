import { invoke } from '@tauri-apps/api/core'
import { MAX_PDF_BYTES } from './pdf'
import {
  catalog,
  type Client,
  type Header,
  type DirectoryItem,
  type Ink,
  type InkDelta,
  type View,
  type EditResult,
  type Events,
} from './types'
async function call<T = View>(op: string, arg = ''): Promise<T> {
  return JSON.parse(await invoke<string>('notes', { op, arg, now: Date.now() }))
}
export async function connect(_events: Events): Promise<Client> {
  return {
    writable: true,
    list: async () => catalog(...(await call<[Header[], DirectoryItem[]]>('list'))),
    change: (action) => call<void>('directory', JSON.stringify(action)),
    open: (id) => call('open', id),
    async create(seed, file) {
      if (!file) return call('create', JSON.stringify(seed))
      // Keep the original binary. JSON.stringify escapes newlines inside the seed.
      const body = new Blob([JSON.stringify(seed), '\n', file])
      return JSON.parse(await invoke<string>('import_pdf', await body.arrayBuffer()))
    },
    edit: (action) => call<EditResult>('edit', JSON.stringify(action)),
    deletedInk: (page) => call<Ink[]>('deleted_ink', page),
    erasePreview: (batch) => call<InkDelta[]>('erase_preview', JSON.stringify(batch)),
    cancelErase: () => call<InkDelta[]>('cancel_erase'),
    retry: () => call('retry'),
    asset: (_, mode = 'open') =>
      invoke<ArrayBuffer>('asset', { verify: mode !== 'open', checkOnly: mode === 'check' }),
    storeLayout: (pdf) => invoke<string>('store_layout', pdf),
    layoutAsset: (key) => invoke<ArrayBuffer>('layout_asset', { key }),
    async importImage(file, expected){
      if(!file.size||file.size>20*1024*1024)throw Error('图片大小应在 20 MiB 以内')
      return JSON.parse(await invoke<string>('import_image',await file.arrayBuffer(), expected ? {headers:{'x-nainote-asset':expected}} : undefined))
    },
    image:key=>invoke<ArrayBuffer>('image',{key}),
    async restoreAsset(key, file) {
      if (!file.size) throw Error('PDF 文件为空')
      if (file.size > MAX_PDF_BYTES) throw Error('PDF 超过 200 MiB 上限')
      const bytes = await file.arrayBuffer()
      await invoke<void>('restore_asset', bytes, { headers: { 'x-nainote-asset': key } })
      return bytes
    },
    close: () => call<void>('close'),
    async takeover() {},
  }
}
