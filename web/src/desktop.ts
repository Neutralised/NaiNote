import { Channel, invoke } from '@tauri-apps/api/core'
import { MAX_PDF_BYTES } from './pdf'
import {
  catalog,
  type Client,
  type CopyResult,
  type Header,
  type DirectoryItem,
  type Ink,
  type InkDelta,
  type LassoResult,
  type PurgePreview,
  type View,
  type EditResult,
  type Events,
} from './types'
import type { Account, Choice, Renewal, Workspace } from './account'

export function enter(choice: Choice, previous?: Workspace) {
  return invoke<Workspace>('enter', { choice, previous: previous?.instance })
}
export async function renew(instance: string, _signal: AbortSignal) {
  return invoke<Renewal>('renew', { instance })
}
export async function connect(account: Account, events: Events): Promise<Client> {
  function request<T>(command: string, args: Record<string, unknown> | ArrayBuffer, key?: string) {
    const headers: Record<string, string> = {
      'x-nainote-instance': account.instance,
    }
    if (key) headers['x-nainote-asset'] = key
    return invoke<T>(command, args, { headers })
  }
  async function call<T = View>(op: string, arg = ''): Promise<T> {
    return JSON.parse(await request<string>('notes', { op, arg, now: Date.now() }))
  }
  return {
    writable: true,
    exports: {
      list: () => call('export_list'),
      // The native store already has a single exclusive owner.
      withRequest: (_, work) => work(),
      replace: (previous, next) => call('export_replace', JSON.stringify({ previous, next })),
      head: (id) => call('export_head', id),
      submit: (id, body, beforeSend) =>
        account.authorized(() => {
          beforeSend()
          return request('cloud_export', { id, action: 'submit', body })
        }),
      query: (id) => account.authorized(() => request('cloud_export', { id, action: 'query' })),
      download: (job, product) =>
        account.authorized(() =>
          request('cloud_export', { id: job.jobId, action: 'download', body: product }),
        ),
    },
    async preparePurge(id) {
      try {
        return await account.authorized(() => request<PurgePreview | null>('prepare_purge', { id }))
      } catch (e) {
        if (e !== 'DOC_PURGED') throw e
        events.syncDirectory()
        return null
      } finally {
        events.refresh()
      }
    },
    purge: (body) => account.authorized(() => request('purge_workspace', { body })),
    saveRecovery: (id) => call<string>('save_recovery', id),
    discardRecovery: (id) => call<void>('discard_recovery', id),
    quota: () => account.authorized(() => request('asset_management', {action: 'quota'})),
    unused: () => account.authorized(() => request('asset_management', {action: 'unused'})),
    releaseAssets: (body) => account.authorized(() => request('asset_management', {action: 'release', body})),
    clearAssets: (id, transfer) =>
      transfer(() => account.authorized(() => request('asset_management', { action: 'clear', id }))),
    async sync() {
      try {
        return await account.authorized(() => request<string[]>('sync_workspace', {}))
      } finally {
        events.refresh()
      }
    },
    listen(signal, reconnecting, notify) {
      const changed = new Channel<string | null>()
      changed.onmessage = (id) => {
        if (!signal.aborted) {
          if (id?.length === 64) notify(undefined, id)
          else notify(id ?? undefined)
        }
      }
      return request<void>('listen_changes', { changed, reconnecting })
    },
    async requiredBy(hash, active) {
      return (await request<string | null>('required_by', { hash, active })) ?? undefined
    },
    async syncAssets(id, mode) {
      const restored = new Channel<string>()
      restored.onmessage = (key) => {
        if (!account.lifetime.signal.aborted) events.restored(key)
      }
      return account.authorized(() => request<boolean>('sync_assets', { id, mode, restored }))
    },
    async syncNote(id) {
      const result = await account.authorized(() =>
        request<'synced' | 'updated' | 'merge' | 'purged'>('sync_note', { id, now: Date.now() }),
      )
      if (result === 'purged') {
        events.refresh()
        events.syncDirectory()
        return 'deferred'
      }
      if (result !== 'merge') return result
      const merged = await events.merge(id, async () => {
        const view = await request<string | null>('merge_note', { id, now: Date.now() })
        if (view) return JSON.parse(view)
      })
      return merged ? 'updated' : 'deferred'
    },
    localNotes: async () =>
      catalog(
        ...(JSON.parse(await request<string>('local_notes', {})) as [Header[], DirectoryItem[]]),
      ),
    pendingAssets: (id) => call<string[]>('pending_assets', id),
    copyLocal: (ids) => request<CopyResult>('copy_local', { ids, now: Date.now() }),
    list: async () => catalog(...(await call<[Header[], DirectoryItem[]]>('list'))),
    async change(action) {
      await call('directory', JSON.stringify(action))
      events.syncDirectory()
    },
    async open(id) {
      if (!account.profile) return call('open', id)
      try {
        const view = await account.authorized(() =>
          request<string>('open_note', { id, now: Date.now() }),
        )
        return JSON.parse(view)
      } catch (e) {
        if (e !== 'DOC_PURGED') throw e
        events.refresh()
        events.syncDirectory()
        throw Error('云端已永久删除，请刷新目录')
      }
    },
    async create(seed, file) {
      if (!file) {
        const view = await call('create', JSON.stringify(seed))
        events.sync()
        return view
      }
      // Keep the original binary. JSON.stringify escapes newlines inside the seed.
      const body = new Blob([JSON.stringify(seed), '\n', file])
      const view = JSON.parse(await request<string>('import_pdf', await body.arrayBuffer()))
      events.sync()
      return view
    },
    async edit(action) {
      const result = await call<EditResult>('edit', JSON.stringify(action))
      events.changed(result.entry.id, !('appended' in result || 'changed' in result))
      return result
    },
    deletedInk: (page) => call<Ink[]>('deleted_ink', page),
    erasePreview: (batch) => call<InkDelta[]>('erase_preview', JSON.stringify(batch)),
    cancelErase: () => call<InkDelta[]>('cancel_erase'),
    lassoSelect: (page, polygon) =>
      call<LassoResult>('lasso_select', JSON.stringify({ page, polygon })),
    async retry() {
      const result = await call('retry')
      events.changed(result.entry.id)
      return result
    },
    asset: (_, mode = 'open') =>
      request<ArrayBuffer>('asset', {
        verify: mode !== 'open',
        checkOnly: mode === 'check',
      }),
    storeLayout: (pdf) => request<string>('store_layout', pdf),
    layoutAsset: (key) => request<ArrayBuffer>('layout_asset', { key }),
    async importImage(file, expected) {
      if (!file.size || file.size > 20 * 1024 * 1024) throw Error('图片大小应在 20 MiB 以内')
      return JSON.parse(await request<string>('import_image', await file.arrayBuffer(), expected))
    },
    image: (key, expected) => request<ArrayBuffer>('image', { key, size: expected && [expected.width, expected.height] }),
    async restoreAsset(key, file) {
      if (!file.size) throw Error('PDF 文件为空')
      if (file.size > MAX_PDF_BYTES) throw Error('PDF 超过 200 MiB 上限')
      const bytes = await file.arrayBuffer()
      await request<void>('restore_asset', bytes, key)
      return bytes
    },
    close: () => call<void>('close'),
    async takeover() {},
  }
}
