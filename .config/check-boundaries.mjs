// Cargo unifies features across a workspace. Check each production root alone.
import { execFileSync } from 'node:child_process'

function cargo(...args) {
  return execFileSync('cargo', [...args, '--locked'], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'inherit'] })
}

for (const feature of ['', 'surface', 'ir', 'vm']) {
  cargo('check', '-p', 'donder-language', '--no-default-features', ...(feature ? ['--features', feature] : []))
}
cargo('check', '-p', 'donder-runtime', '--no-default-features')

const documents = ['frontend', 'model', 'data-derive', 'audio-analysis']
const roots = {
  frontend: [],
  model: [],
  'project-io': documents,
  'language-server': ['project-io', ...documents],
  editor: ['project-io', ...documents],
  'device-protocol': [],
  compiler: ['runtime', 'runtime-iram'],
  runtime: ['runtime-iram'],
}
for (const [root, allowed] of Object.entries(roots)) {
  const pkg = 'donder-' + root
  const tree = cargo('tree', '-p', pkg, '-e', 'normal,build', '--prefix', 'none', '--format', '{p}|{f}')
  const languages = root === 'compiler' ? ['ir', 'surface', 'vm'] :
    root === 'runtime' ? ['vm'] : root === 'device-protocol' ? [] : ['surface']
  for (const line of tree.trim().split(/\r?\n/)) {
    const [spec, features] = line.split('|')
    const name = spec.split(' ')[0]
    if (name === 'egg' && root !== 'compiler') throw Error(pkg + ' depends on egg')
    if (!name.startsWith('donder-')) continue
    if (![root, 'workspace-hack', 'language', ...allowed].includes(name.slice(7))) {
      throw Error(pkg + ' depends on ' + name)
    }
    const enabled = features.split(' ')[0].split(',')
    if (name === 'donder-language' && ['surface', 'ir', 'vm'].some(f => enabled.includes(f) !== languages.includes(f))) {
      throw Error(pkg + ' has unexpected language features ' + features)
    }
    if (enabled.includes('work-trace') || enabled.includes('tooling') || (root !== 'compiler' && enabled.includes('builder'))) {
      throw Error(pkg + ' enables private tooling in ' + line)
    }
  }
  cargo('check', '-p', pkg)
}
