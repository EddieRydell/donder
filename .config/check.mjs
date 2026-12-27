// Runs the `pnpm check` gate, overlapping independent tracks (Rust workspace,
// frontend, and firmware host storage tests) while serializing Cargo commands
// that share the root `target/` directory.
import { spawn } from 'node:child_process'
import { resolve } from 'node:path'

const root = resolve(import.meta.dirname, '..')
const useShell = process.platform === 'win32'

function runPnpm(label, args) {
  const started = performance.now()
  return new Promise((resolveTask) => {
    const child = spawn('pnpm', args, {
      cwd: root,
      shell: useShell,
      stdio: ['ignore', 'pipe', 'pipe'],
    })
    const chunks = []
    child.stdout.on('data', (chunk) => chunks.push(chunk))
    child.stderr.on('data', (chunk) => chunks.push(chunk))
    child.on('error', (error) => {
      const seconds = (performance.now() - started) / 1000
      console.error(`FAIL ${label} (${seconds.toFixed(1)}s)`)
      resolveTask({ label, ok: false, seconds, output: String(error) })
    })
    child.on('close', (code, signal) => {
      const seconds = (performance.now() - started) / 1000
      const ok = code === 0
      const status = ok ? 'ok  ' : 'FAIL'
      const log = ok ? console.log : console.error
      log(`${status} ${label} (${seconds.toFixed(1)}s)`)
      const output = Buffer.concat(chunks).toString('utf8')
      const detail = ok
        ? ''
        : output || `Exited with ${signal ?? code}.`
      resolveTask({ label, ok, seconds, output: detail })
    })
  })
}

async function runSequence(steps) {
  const results = []
  for (const [label, args] of steps) {
    const result = await runPnpm(label, args)
    results.push(result)
    if (!result.ok) break
  }
  return results
}

const started = performance.now()
// Two balanced tracks avoid CPU oversubscription and Cargo package-cache lock
// contention while hiding the entire frontend + storage track behind the Rust
// workspace checks.
const trackResults = await Promise.all([
  runSequence([
    ['rust:hakari', ['rust:hakari']],
    ['rust:boundaries', ['rust:boundaries']],
    ['rust:test', ['rust:test']],
  ]),
  runSequence([
    ['rust:fmt', ['rust:fmt']],
    ['lint', ['lint']],
    ['knip', ['--dir', 'apps/desktop/frontend', 'knip']],
    ['frontend:build', ['frontend:build']],
    ['frontend:test', ['frontend:test']],
    ['storage:test', ['storage:test']],
  ]),
])

const results = trackResults.flat()
const failures = results.filter((result) => !result.ok)
const totalSeconds = (performance.now() - started) / 1000

for (const failure of failures) {
  console.error(`\n--- ${failure.label} ---\n${failure.output.trimEnd()}`)
}

if (failures.length > 0) {
  console.error(`\ncheck failed (${failures.map((f) => f.label).join(', ')}) in ${totalSeconds.toFixed(1)}s`)
  process.exit(1)
}

console.log(`\ncheck passed in ${totalSeconds.toFixed(1)}s`)
