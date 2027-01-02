import type { EraseFilter } from './palette'

export const UNAUTHORIZED = 'REPLICA_UNAUTHORIZED'
export const validId = (id: string) =>
  /^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/.test(id)

export type ImageSource = { hash: string; width: number; height: number }
export type Chapter = {
  standalone: boolean
  layout: { hash: string; sourceHash: string; count: number } | null
  sourceHash: string
  sheets: Sheet[]
  id: string
  deleted: boolean
  blocks: Paragraph[]
}
export type Paragraph = {
  emoji?: boolean
  id: string | null
  text: string
  kind: string
  checked: boolean
  ink?: Ink[]
  syntax?: string
  style: {
    type?: string
    cells?: [number, number][]
    align?: ('left' | 'center' | 'right')[]
    marks?: [number, number, string, string | boolean][]
    language?: string
    height?: number
    source?: ImageSource
    widthRatio?: number
    level?: number
    quoteDepth?: number
    listKind?: string
    start?: number
    depth?: number
  }
  continuation?: string
  delimiters?: [number, string][]
  spans: {
    start: number
    end: number
    syntax?: string
    attrs: Record<string, string | number | boolean>
  }[]
}
export type BlockEdit =
  | { op: 'moveBlock'; before: number }
  | { op: 'removeBlock' }
  | { op: 'resize'; size: number }
  | { op: 'draw'; samples: Point[]; width: number; color: number; thinning: number; multiply: boolean }
  | { op: 'caption'; text: string }
  | { op: 'check'; checked: boolean }
type SourcePoint = { block: number; offset: number }
export type Intent =
  | { op: 'undo' }
  | { op: 'redo' }
  | { op: 'replace'; from: SourcePoint; to: SourcePoint; text: string }
  | (BlockEdit & { block: number })
  | (SourcePoint & {
      op: 'embed'
      content: { kind: 'imageBlock'; source: ImageSource; text: string } | { kind: 'inkBlock' }
    })
type ChapterEdit =
  | (Exclude<Intent, { op: 'undo' } | { op: 'redo' }> & { id: string })
  | { op: 'insert'; after: string | null; text: string }
  | { op: 'delete' | 'restore'; id: string }
  | { op: 'publish'; id: string; hash: string; sourceHash: string; count: number }
export type Header = {
  version: number[]
  id: string
  position: number
  modified: number
  pages: number
  asset: string | null
}
export type Point = [number, number, number]
export type Ink = { id: string; color: number; multiply: boolean; paths: Point[][] }
export type InkDelta = {
  page: string
  id: string
  paths: Point[][]
  color?: number
  multiply?: boolean
  after?: string
}
export type SelectedRange = { start: number; end: number }
export type SelectedItem = {
  id: string
  spans: SelectedRange[]
  indices: number[]
  whole: boolean
}
export type LassoResult = { items: SelectedItem[]; bounds: [number, number, number, number] | null }
export type EraseBatch = {
  page: string
  samples: Point[]
  radius: number
  partial: boolean
  filter: EraseFilter
  window?: [number, number, number, number]
}
type Paper = {
  id: string
  rotation: number
  source?: Source
  pdf: number | null
  height: number
}
export type Sheet = Paper & { ink: Ink[] }
export type DeletedSheet = Paper & { strokes: number }
type Order = { order: { id: string; deleted: boolean; sheets: string[] | null }[] }
export type View = Order & {
  sections: Chapter[]
  entry: Header
  pages: Sheet[]
  deleted: DeletedSheet[]
  undo: boolean
  redo: boolean
}
export type EditResult = Pick<View, 'entry' | 'undo' | 'redo'> &
  (
    | (Order & {
        pages: (Paper & { ink?: Ink[] })[]
        deleted: DeletedSheet[]
        sections?: Chapter[]
      })
    | { page: string; appended: Ink }
    | { changed: InkDelta[]; selection?: LassoResult }
    | (Order & { chapter: Chapter })
    | (Order & { added: Sheet })
    | {
        patch: Pick<Chapter, 'id' | 'sourceHash' | 'blocks'> & {
          start: number
          deleteCount: number
        }
      }
    | (Order & { sections: Chapter[] })
  )
export type Source = { bounds: number[]; unit: number; rotation: number }
export type Seed = {
  parent: string | null
  title: string
  pages: Source[]
  blankPages?: number
  markdown?: string
}
export type Edit =
  | { type: 'markdown'; version: number[]; edit: ChapterEdit }
  | { type: 'add' | 'addMarkdown'; after: string | null }
  | { type: 'undo' | 'redo' }
  | { type: 'rotate'; page: string; rotation: number }
  | { type: 'move'; page: string; to: number }
  | { type: 'deletePage' | 'clearOverflow'; page: string }
  | { type: 'restorePage'; page: string }
  | {
      type: 'pen'
      page: string
      samples: Point[]
      color: number
      thinning: number
      multiply: boolean
      width: number
    }
  | ({ type: 'erase' } & EraseBatch)
  | { type: 'translate'; page: string; items: SelectedItem[]; dx: number; dy: number }
export type PenEdit = Extract<Edit, { type: 'pen' }>
export type TranslateEdit = Extract<Edit, { type: 'translate' }>
export type DirectoryItem = {
  parent: string | null
  folder: boolean
  id: string
  title: string
  trashed: boolean
}
export type Entry = DirectoryItem & {
  recovery?: boolean
  modified: number
  asset?: string | null
  pages?: number
}
export type Change =
  | { type: 'folder'; parent: string | null; title: string }
  | { type: 'move'; parent: string | null; id: string }
  | { type: 'rename'; id: string; title: string }
  | { type: 'trash'; id: string; trashed: boolean }
export function catalog(headers: Header[], items: DirectoryItem[]): Entry[] {
  const byId = new Map(headers.map((h) => [h.id, h]))
  return items.map((item) => ({ modified: 0, ...byId.get(item.id), ...item }))
}
export type CopyResult = { copied: number; error?: string }
export type Quota = { quotaBytes: number; usedBytes: number; reservedBytes: number }
export type Unused = { hash: string; size: number; hiddenRefs: { docId: string; unitId: string; blockId?: string }[] }
export type Release = { requestId: string; assets: Pick<Unused, 'hash' | 'hiddenRefs'>[] }
export type AssetMode = 'background' | 'open' | 'manual' | { repair: string[] }

export type Version = Record<string, string>
export type PurgeRequest = {
  requestId: string
  targetId: string
  workspaceVersion: Version
  members: { id: string; parentId: string | null; kind: 'note' | 'folder'; version?: Version }[]
}
export type PurgePreview = { paths: string[]; body: PurgeRequest }
export interface Client {
  exports: import('./exports').Exports
  preparePurge(id: string): Promise<PurgePreview | null>
  purge(body: PurgeRequest): Promise<void>
  saveRecovery(id: string): Promise<string>
  discardRecovery(id: string): Promise<void>
  quota(): Promise<Quota>
  unused(): Promise<{ assets: Unused[] }>
  releaseAssets(body: Release): Promise<void>
  clearAssets(id: string, transfer: (work: () => Promise<number>) => Promise<number>): Promise<number>
  sync(): Promise<string[]>
  syncNote(id: string): Promise<'synced' | 'updated' | 'deferred'>
  listen(signal: AbortSignal, reconnecting: boolean, notify: (id?: string, asset?: string) => void): Promise<void>
  localNotes(): Promise<Entry[]>
  requiredBy(hash: string, active?: string): Promise<string | undefined>
  syncAssets(id: string, mode: AssetMode): Promise<boolean>
  pendingAssets(id: string): Promise<string[]>
  copyLocal(ids: string[]): Promise<CopyResult>
  storeLayout(pdf: ArrayBuffer): Promise<string>
  layoutAsset(key: string): Promise<ArrayBuffer>
  importImage(file: File, expected?: string): Promise<ImageSource>
  image(key: string, expected?: ImageSource): Promise<ArrayBuffer>
  change(action: Change): Promise<void>
  list(): Promise<Entry[]>
  create(seed: Seed, data?: File): Promise<View>
  open(id: string): Promise<View>
  edit(action: Edit): Promise<EditResult>
  deletedInk(page: string): Promise<Ink[]>
  erasePreview(batch: EraseBatch): Promise<InkDelta[]>
  cancelErase(): Promise<InkDelta[]>
  lassoSelect(page: string, polygon: [number, number][]): Promise<LassoResult>
  retry(): Promise<View>
  asset(key: string, mode?: 'open' | 'check' | 'recover'): Promise<ArrayBuffer>
  restoreAsset(key: string, file: File): Promise<ArrayBuffer>
  close(): void | Promise<void>
  takeover(): Promise<void>
  readonly writable: boolean
}
export type Events = {
  syncDirectory: () => void
  sync: () => void
  changed: (id?: string, references?: boolean) => void
  merge: (id: string, commit: () => Promise<View | undefined>) => Promise<boolean>
  refresh: () => void
  restored: (hash: string) => void
  canYield: () => boolean
  readOnly: () => void
}
