// From the workspace root after the vm_cost Criterion group.
// Time differences cancel the common frame and branch overhead.
import { readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';

const root = process.argv.slice(2).find(arg => arg !== '--write') ?? 'target/criterion';
const path = 'crates/donder-language/src/compiler/lower/cost.rs';
let model = readFileSync(path, 'utf8');
for (const op of ['basic', 'trig', 'sqrt', 'power']) {
  function marginal(lanes, runs) {
    function median(length) {
      const id = [op, lanes, runs, length].join('-');
      return JSON.parse(readFileSync(join(root, 'vm_cost', id, 'new/estimates.json'), 'utf8')).median.point_estimate;
    }
    const slope = (median(28) - median(4)) / 24;
    if (!(slope > 0 && Number.isFinite(slope))) throw Error('Repeat noisy calibration for ' + op);
    return slope;
  }

  // Linear through the dense endpoints. Measure the cost of extra runs
  // at equal population. Two other mask shapes are reserved for validation.
  const small = marginal(8, 1);
  const lane = Math.max(0, (marginal(128, 1) - small) / 120);
  const dispatch = Math.max(0, small - 8 * lane);
  const run = Math.max(0, (marginal(64, 32) - marginal(64, 1)) / 31);
  const error = [[64, 8], [32, 16]].map(([n, r]) => {
    const predicted = dispatch + lane * n + run * (r - 1);
    const actual = marginal(n, r);
    return Math.round(100 * (predicted / actual - 1));
  });
  const weights = [dispatch, lane, run].map(x => Math.round(x * 10));
  const prefix = 'const ' + op.toUpperCase() + ': Self = Self::new(';
  const at = model.indexOf(prefix);
  if (at < 0) throw Error('Missing coefficient for ' + op);
  model = model.slice(0, at + prefix.length) + weights.join(', ') + model.slice(model.indexOf(');', at));
  console.log(op, 'ns per dispatch, lane, extra run', [dispatch, lane, run].map(x => x.toFixed(2)), 'held-out error (%)', error);
}

if (process.argv.includes('--write')) writeFileSync(path, model);
