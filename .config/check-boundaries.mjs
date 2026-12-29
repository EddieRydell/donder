// Cargo unifies features across a workspace. Check each production root's
// dependency graph and isolated feature set.
import { execFile, execFileSync } from 'node:child_process'
import { availableParallelism } from 'node:os'
import { promisify } from 'node:util'

const execFileAsync = promisify(execFile)

function cargo(...args) {
  return execFileSync('cargo', [...args, '--locked'], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'inherit'] })
}

async function cargoAsync(...args) {
  const { stdout } = await execFileAsync('cargo', [...args, '--locked'], {
    encoding: 'utf8',
    maxBuffer: 16 * 1024 * 1024,
  })
  return stdout
}

// Direct production edges. Compute transitive permissions here so adding a
// dependency to a leaf never requires editing all of its consumers.
const applications = ['compiler', 'editor', 'frontend', 'gpu', 'import', 'language', 'language-server', 'model', 'output', 'preview', 'project-io']
const roots = {
  language: [],
  'runtime-iram': [],
  'audio-analysis': [],
  'data-derive': [],
  frontend: ['language'],
  model: ['language'],
  'project-io': ['audio-analysis', 'data-derive', 'frontend', 'language', 'model'],
  'language-server': ['frontend', 'language', 'project-io'],
  editor: ['language', 'model', 'project-io'],
  'device-protocol': ['language'],
  esat: ['language'],
  compiler: ['language', 'runtime', 'esat'],
  gpu: ['compiler', 'language', 'runtime'],
  runtime: ['language', 'runtime-iram'],
  import: ['audio-analysis', 'language', 'model', 'project-io'],
  output: ['language', 'model', 'runtime'],
  'fixture-capture': ['language', 'model', 'output'],
  preview: ['audio-analysis', 'compiler', 'editor', 'gpu', 'language', 'model', 'project-io'],
  cli: applications,
  web: ['audio-analysis', 'compiler', 'editor', 'gpu', 'import', 'language', 'language-server', 'model', 'output', 'preview', 'project-io', 'runtime'],
  desktop: [...applications, 'audio-analysis', 'device-protocol', 'fixture-capture', 'runtime'],
}

// Crates excluded from donder-workspace-hack (see .config/hakari.toml); keep
// each in its own cargo check so it never unifies external features with the hack.
const noWorkspaceHack = new Set(['language', 'runtime', 'runtime-iram', 'device-protocol'])

const { packages } = JSON.parse(cargo('metadata', '--format-version', '1', '--no-deps'))
for (const { name, dependencies } of packages) {
  if (['donder-workspace-hack', 'donder-test-support'].includes(name)) continue
  const direct = roots[name.slice(7)]
  if (!direct) throw Error('Missing production boundary for ' + name)
  for (const dep of dependencies) {
    if (dep.kind === 'dev' || dep.name === 'donder-workspace-hack') continue
    if (dep.name.startsWith('donder-') && !direct.includes(dep.name.slice(7))) {
      throw Error(name + ' directly depends on ' + dep.name)
    }
    if (dep.name === 'oatlog' && name !== 'donder-esat') throw Error(name + ' directly depends on oatlog')
  }
}

// Verify every production root's resolved dependency tree and features with
// bounded concurrency, and group roots with identical isolated feature sets
// into shared `cargo check` calls.
const checkBuckets = new Map()
const queue = Object.keys(roots)
const concurrency = Math.min(4, availableParallelism(), queue.length)
await Promise.all(
  Array.from({ length: concurrency }, async () => {
    while (queue.length > 0) {
      const root = queue.shift()
      const allowed = new Set([root])
      for (const owner of allowed) for (const dep of roots[owner]) allowed.add(dep)
      const pkg = 'donder-' + root
      const tree = await cargoAsync('tree', '-p', pkg, '-e', 'normal,build', '--prefix', 'none', '--format', '{p}|{f}')
      const languages = root === 'language' || allowed.has('compiler') ? ['ir', 'surface', 'vm'] :
        root === 'esat' ? ['ir'] :
        root === 'runtime' ? ['vm'] :
        allowed.has('output') ? ['surface', 'vm'] :
        root === 'device-protocol' ? [] : ['surface']
      for (const line of tree.trim().split(/\r?\n/)) {
        const [spec, features] = line.split('|')
        const name = spec.split(' ')[0]
        if (name === 'oatlog' && !allowed.has('esat')) throw Error(pkg + ' depends on oatlog')
        if (!name.startsWith('donder-')) continue
        if (name !== 'donder-workspace-hack' && !allowed.has(name.slice(7))) {
          throw Error(pkg + ' depends on ' + name)
        }
        const enabled = features.split(' ')[0].split(',')
        if (name === 'donder-language' && ['surface', 'ir', 'vm'].some(f => enabled.includes(f) !== languages.includes(f))) {
          throw Error(pkg + ' has unexpected language features ' + features)
        }
        if (enabled.includes('work-trace') || enabled.includes('tooling') || (!allowed.has('compiler') && enabled.includes('builder'))) {
          throw Error(pkg + ' enables private tooling in ' + line)
        }
      }
      const bucketKey = noWorkspaceHack.has(root)
        ? `solo:${root}`
        : `lang=${languages.join(',')}|compiler=${allowed.has('compiler')}|runtime=${allowed.has('runtime')}`
      if (!checkBuckets.has(bucketKey)) checkBuckets.set(bucketKey, [])
      checkBuckets.get(bucketKey).push(pkg)
    }
  })
)

for (const feature of ['', 'surface', 'ir', 'vm']) {
  cargo('check', '-p', 'donder-language', '--no-default-features', ...(feature ? ['--features', feature] : []))
}
cargo('check', '-p', 'donder-runtime', '--no-default-features')

for (const pkgs of checkBuckets.values()) {
  pkgs.sort()
  cargo('check', ...pkgs.flatMap(pkg => ['-p', pkg]))
}
