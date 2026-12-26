import { invoke } from '@tauri-apps/api/core'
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
    async asset() {
      return new Blob([await invoke<ArrayBuffer>('asset', { verify: false })], { type: 'application/pdf' })
    },
    async verifyAsset() {
      await invoke('asset', { verify: true })
    },
    close: () => call<void>('close'),
    async takeover() {},
  }
}
