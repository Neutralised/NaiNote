// Cache only the published reader and PDF.js resources. Documents stay in IndexedDB.
import { createHash } from 'node:crypto'
import { readFileSync, readdirSync, writeFileSync } from 'node:fs'
const files = readdirSync('dist', { recursive: true, withFileTypes: true })
  .filter((f) => f.isFile() && f.name !== 'sw.js')
  .map((f) => `${f.parentPath}/${f.name}`.replaceAll('\\', '/').slice(4))
  .sort()
const hash = createHash('sha256')
for (const file of files) hash.update(file).update(readFileSync('dist' + file))
const cache = 'nainote-ui-' + hash.digest('hex').slice(0, 16)
writeFileSync(
  'dist/sw.js',
  `
const version=${JSON.stringify(cache)},files=${JSON.stringify(files)}
self.addEventListener('install',e=>{self.skipWaiting();e.waitUntil(caches.open(version).then(cache=>cache.addAll(files)))})
self.addEventListener('activate',e=>e.waitUntil((async()=>{
 for(const name of await caches.keys())if(name.startsWith('nainote-ui-')&&name!==version)await caches.delete(name)
 await self.clients.claim()
})()))
self.addEventListener('fetch',e=>{
 const url=new URL(e.request.url)
 const path=url.pathname==='/'?'/index.html':url.pathname
 if(e.request.method==='GET'&&url.origin===location.origin&&files.includes(path)){
  e.respondWith(caches.open(version).then(async cache=>(await cache.match(path))||fetch(e.request)))
 }
})
`,
)
