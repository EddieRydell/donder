import assert from 'node:assert/strict';
import { test } from 'node:test';
import { copyFileSync, mkdirSync, mkdtempSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { execFileSync, spawnSync } from 'node:child_process';
import { checkWorkspace } from './check-boundaries.mjs';
import { auditMemory, auditPlacement, auditWidth } from '../firmware/esp32/audit.mjs';

const scratch = resolve(import.meta.dirname, '../target/boundary-tests');
mkdirSync(scratch, { recursive: true });

function fixture(deps) {
  const cwd = mkdtempSync(join(scratch, 'graph-'));
  writeFileSync(join(cwd, 'Cargo.toml'), '[workspace]\nresolver="2"\nmembers=["*pkg"]\n');
  for (const [name, spec] of Object.entries(deps)) {
    const dir = join(cwd, name + '-pkg');
    mkdirSync(join(dir, 'src'), { recursive: true });
    writeFileSync(join(dir, 'src/lib.rs'), '');
    writeFileSync(join(dir, 'Cargo.toml'), '[package]\nname="donder-' + name +
      '"\nversion="0.1.0"\nedition="2024"\n' + spec);
  }
  execFileSync('cargo', ['generate-lockfile', '--offline'], { cwd });
  return cwd;
}

const machine = 'donder-machine={path="../machine-pkg"}';
test('dev fixtures stay outside production, build dependencies do not', () => {
  const graph = { reference: '[dev-dependencies]\n' + machine, machine: '' };
  assert.equal(checkWorkspace(fixture(graph)).length, 2);
  graph.reference = '[build-dependencies]\n' + machine;
  assert.throws(() => checkWorkspace(fixture(graph)), /donder-reference -> donder-machine/);
});

test('renamed optional edges behind a legal dependency fail under feature unification', () => {
  const cwd = fixture({
    reference: '[dependencies]\ndonder-ir={path="../ir-pkg"}',
    ir: '[dependencies]\nhidden={package="donder-machine",path="../machine-pkg",optional=true}',
    machine: '',
  });
  assert.throws(() => checkWorkspace(cwd), /donder-ir -> donder-machine/);
});

test('portable dependency closure cannot pull host features', () => {
  const cwd = fixture({
    machine: '[dependencies]\ndonder-values={path="../values-pkg"}',
    values: '[dependencies]\ndonder-workspace-hack={path="../workspace-hack-pkg"}',
    'workspace-hack': '',
  });
  assert.throws(() => checkWorkspace(cwd), /donder-values -> donder-workspace-hack/);
});

test('linked audits require actual instructions from each owner', () => {
  const sizes = new Map([[16, 4], [32, 4], [48, 4]]);
  const code = '10 <donder_runtime[abc]::interpreter::run>:\n 10: ret\n' +
    '20 <<donder_machine::Header>::read>:\n 20: ret\n' +
    '30 <donder_values::clock::scale>:\n 30: ret\n 34: call8 <__muldi3>';
  assert.deepEqual(auditWidth(sizes, code), { runtime: 1, machine: 1, values: 1 });
  assert.throws(() => auditWidth(sizes, code.replace('30: ret', '')), /No instructions.*values/);
  assert.throws(() => auditWidth(sizes, code.replace('20: ret', '20: call8 <__adddf3>')), /__adddf3/);
  assert.throws(() => auditWidth(sizes, ''), /No instructions/);
  assert.throws(() => auditPlacement(''), /No interpreter/);
  assert.throws(() => auditPlacement('400d0000 T donder_runtime::interpreter::step'), /outside/);
  auditPlacement('40080000 T donder_runtime[abc]::interpreter::run');
});

test('portable lint policy rejects all five wide types', () => {
  const cwd = fixture({ values: '' });
  const dir = join(cwd, 'values-pkg');
  copyFileSync(resolve(import.meta.dirname, '../crates/donder-values/clippy.toml'), join(dir, 'clippy.toml'));
  writeFileSync(join(dir, 'src/lib.rs'), 'pub struct Wide(pub u64, pub i64, pub u128, pub i128, pub f64);');
  const probe = spawnSync('cargo', ['clippy', '--offline', '--message-format=json', '--', '-Dclippy::disallowed_types'], { cwd, encoding: 'utf8' });
  const errors = probe.stdout.trim().split(/\r?\n/).map(line => JSON.parse(line))
    .filter(entry => entry.message?.code?.code === 'clippy::disallowed_types');
  assert.equal(probe.status, 101, probe.stderr);
  assert.equal(errors.length, 5, probe.stdout);
});

test('a linked board needs disjoint show and DMA memory and resident playback', () => {
  const symbols = [
    '3ffe8000 00010000 B loader::SHOW',
    '3fff8000 00007620 B loader::board::OUTPUT',
    '3ffb0000 0000f800 B loader::HEAP',
    '3ffc0000 00004010 B loader::RENDER_STACK',
    '3ffd0000 B _stack_end_cpu0',
    '3ffe0000 B _stack_start_cpu0',
    '40080000 00000100 T donder_esp32::flash_pause::checkpoint',
    ...['step','evaluate','execute'].map((fn, index) =>
      '4008' + (index + 1) + '000 00000100 T donder_runtime::interpreter::' + fn),
    '40084000 00000100 T <donder_machine::instruction::Instruction>::decode',
    '40085000 00000100 T <donder_machine::Instructions as core::iter::Iterator>::next',
    '3ff80000 00001000 B donder_esp32::network::discovery::dhcp::serve::POOL',
    '3ff81000 00000400 B donder_esp32::network::discovery::dhcp::serve::PACKET',
    '3ff81400 00000800 B donder_esp32::network::discovery::mdns::run::BUFFERS',
    '40094000 T _rwtext_end',
  ].join('\n');
  auditMemory(symbols);
  assert.throws(() => auditMemory(symbols.replace('3fff8000', '3fff7000')), /overlap/);
  assert.throws(() => auditMemory(symbols.replace('00010000', '0000ffff')), /extent/);
  assert.throws(() => auditMemory(symbols.replace('40080000', '400d0000')), /extent/);
  for (const name of ['::execute', '::decode', '::next', '::POOL', '::PACKET', '::BUFFERS']) {
    assert.throws(() => auditMemory(symbols.replace(name, '::elided')), /Missing/);
  }
  assert.throws(() => auditMemory(symbols.replace('3ff81400', '3ff81c00')), /extent/);
});
