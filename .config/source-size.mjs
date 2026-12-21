// Physical, nonblank Rust lines, including comments and attributes. Report
// by responsibility so moving show construction or encoding cannot hide it.
import { execFileSync } from 'node:child_process';
import { globSync, readFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';

const root = resolve(import.meta.dirname, '..');
const totals = new Map();
const core = ['values', 'ir', 'frontend', 'program', 'compiler', 'machine'];
for (const cwd of [root, resolve(root, 'firmware/esp32')]) {
  const { packages } = JSON.parse(execFileSync('cargo',
    ['metadata', '--locked', '--no-deps', '--format-version', '1'], { cwd }));
  for (const pkg of packages) {
    const dir = dirname(pkg.manifest_path);
    const files = globSync(['build.rs', '{src,tests,benches,examples}/**/*.rs'], { cwd: dir });
    for (const path of files) {
      const file = path.replaceAll('\\', '/');
      const role = pkg.name === 'donder-model' && /^src\/program[./]/.test(file)
        ? 'program' : pkg.name.slice('donder-'.length);
      const counts = totals.get(role) ?? { source: 0, checks: 0 };
      const text = readFileSync(resolve(dir, path), 'utf8').replaceAll('\r\n', '\n');
      const nonblank = s => s.split('\n').filter(line => line.trim()).length;
      const checks = /(^|\/)(tests[./]|benches\/|examples\/)/.test(file);
      // The source column includes tooling, mixed cfgs and test helpers in
      // ordinary modules. Separate out dedicated files and inline test modules.
      const src = checks ? '' : text.replace(/^#\[cfg\(test\)\]\nmod tests \{\n[\s\S]*?^}$/gm, '');
      counts.source += nonblank(src);
      counts.checks += nonblank(text) - nonblank(src);
      totals.set(role, counts);
    }
  }
}
console.table(Object.fromEntries([...totals].sort(([a], [b]) => a.localeCompare(b))));
const sum = roles => roles.reduce((n, role) => n + totals.get(role).source, 0);
console.log('Language through encoding, including model/program:', sum(core));
console.log('Including execution and independent reference:', sum([...core, 'runtime', 'reference']));
console.log('Both workspaces:', sum([...totals.keys()]));
