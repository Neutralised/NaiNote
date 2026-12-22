import { execFileSync } from 'node:child_process'
import { join } from 'node:path'
const run = (cmd, args) => execFileSync(cmd, args, { stdio: 'inherit' })
const target = process.env.CARGO_TARGET_DIR || '../target'
const release = process.argv.includes('--release')
run('cargo', [
  'build',
  '--locked',
  '-p',
  'note-client',
  '--target',
  'wasm32-unknown-unknown',
  ...(release ? ['--release'] : []),
])
run('wasm-bindgen', [
  '--target',
  'web',
  '--out-dir',
  'pkg',
  join(target, 'wasm32-unknown-unknown', release ? 'release' : 'debug', 'note_client.wasm'),
])
