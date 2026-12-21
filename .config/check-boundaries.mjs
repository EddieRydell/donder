import { execFileSync } from 'node:child_process';
import { resolve } from 'node:path';

// Allowed immediate dependencies. Checking each parent (including external
// parents) prevents a path through a helper crate from bypassing the graph.
const allowed = new Map(Object.entries({
  values: [],
  ir: ['values'],
  frontend: ['ir', 'values'],
  model: ['ir', 'values'],
  'project-io': ['frontend', 'model', 'values', 'data-derive', 'audio-analysis'],
  machine: ['values'],
  compiler: ['ir', 'machine', 'values'],
  runtime: ['machine', 'values'],
  reference: ['ir', 'values'],
  'device-protocol': ['values'],
  output: ['model', 'values', 'runtime'],
  editor: ['model', 'project-io', 'values'],
  'language-server': ['project-io', 'frontend', 'model', 'values'],
  import: ['project-io', 'model', 'values'],
  preview: ['runtime', 'machine', 'values'],
  'data-derive': [],
  'audio-analysis': [],
  'workspace-hack': [],
  'device-storage': ['device-protocol', 'values'],
  esp32: ['device-storage', 'runtime', 'machine', 'values', 'device-protocol'],
}));
const host = ['cli', 'desktop'];
const portable = new Set(['values', 'machine', 'runtime', 'device-protocol', 'device-storage', 'esp32']);
for (const app of host) {
  allowed.set(app, [...allowed.keys()].filter(name => !['reference', 'esp32', 'device-storage'].includes(name)));
}

function cargo(cwd, ...args) {
  return execFileSync('cargo', args, { cwd, encoding: 'utf8', maxBuffer: 128 * 1024 * 1024 });
}

function role(name) {
  if (!name.startsWith('donder-')) return null;
  const key = name.slice(7);
  if (!allowed.has(key)) throw Error('Unknown production role ' + name);
  return key;
}

function checkTree(tree, roots) {
  const stack = [];
  const seen = new Set();
  for (const line of tree.split(/\r?\n/)) {
    if (!line) continue;
    const match = /^(\d+)([\w-]+) v/.exec(line);
    if (!match || +match[1] > stack.length) throw Error('Unexpected cargo tree entry ' + line);
    const [, depth, name] = match;
    stack.length = +depth;
    const child = role(name);
    if (!stack.length) {
      seen.add(name);
    } else {
      const parent = role(stack.at(-1));
      const hack = child === 'workspace-hack' && parent && !portable.has(parent);
      if ((child && !hack && !allowed.get(parent)?.includes(child)) ||
          (name === 'egg' && parent !== 'compiler')) {
        throw Error('Forbidden dependency path ' + [...stack, name].join(' -> '));
      }
    }
    stack.push(name);
  }
  for (const name of roots) if (!seen.has(name)) throw Error('No production tree for ' + name);
}

export function checkWorkspace(cwd) {
  const metadata = JSON.parse(cargo(cwd, 'metadata', '--format-version', '1', '--no-deps', '--locked'));
  const roots = metadata.packages.map(pkg => pkg.name);
  if (!roots.length || roots.some(name => !role(name))) throw Error('Unclassified workspace member');
  const tree = (...args) => cargo(cwd, 'tree', '--locked', '--target', 'all',
    '--edges', 'normal,build', '--prefix', 'depth', ...args);
  checkTree(tree('--workspace', '--all-features'), roots);
  for (const name of roots) {
    checkTree(tree('-p', name), [name]);
    if (portable.has(role(name))) checkTree(tree('-p', name, '--no-default-features'), [name]);
  }
  return roots;
}

if (import.meta.main) {
  const cwd = resolve(import.meta.dirname, '..');
  const roots = checkWorkspace(cwd);
  const embedded = checkWorkspace(resolve(cwd, 'firmware/esp32'));
  console.log('Checked firmware dependencies', embedded);
  for (const name of roots) {
    const args = ['--locked', '-p', name];
    if (portable.has(role(name))) args.push('--no-default-features');
    cargo(cwd, 'check', ...args);
    if (['values', 'machine', 'runtime'].includes(role(name))) {
      cargo(cwd, 'clippy', ...args, '--', '-Dclippy::disallowed_types');
    }
  }
  console.log('Checked isolated production roots and unified features', roots);
}
