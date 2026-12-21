import { spawnSync } from 'node:child_process';
import { join } from 'node:path';

const directory = import.meta.dirname;

// Every retained entry into the interpreter must be in instruction RAM.
const INSTRUCTION_RAM_MODULES = /^<?donder_runtime(?:\[[0-9a-f]+\])?::interpreter::/;
const INSTRUCTION_RAM = [0x40080000, 0x400a0000];

export function checkLoaderLayout(nm) {
  const elf = join(directory, 'target/xtensa-esp32-none-elf/release/loader');
  const listed = spawnSync(nm, ['--defined-only', '--print-size', '--demangle', elf], { encoding: 'utf8', maxBuffer: 64 * 1024 * 1024 });
  if (listed.error) throw listed.error;
  if (listed.status !== 0) throw new Error(`nm failed (${listed.status}).`);
  auditPlacement(listed.stdout);
  auditMemory(listed.stdout);
}

export function auditPlacement(symbols) {
  let placed = 0;
  const misplaced = [];
  for (const line of symbols.split(/\r?\n/)) {
    const match = line.match(/^([0-9a-f]+) (?:[0-9a-f]+ )?[tT] (.+)$/);
    if (!match || !INSTRUCTION_RAM_MODULES.test(match[2])) continue;
    const address = Number.parseInt(match[1], 16);
    if (address >= INSTRUCTION_RAM[0] && address < INSTRUCTION_RAM[1]) placed += 1;
    else misplaced.push(match[2].trim());
  }
  if (misplaced.length > 0) throw new Error(`Interpreter code linked outside instruction RAM:\n${misplaced.join('\n')}`);
  if (placed === 0) throw new Error('No interpreter code found in instruction RAM; update INSTRUCTION_RAM_MODULES.');
  console.log(`Instruction RAM: ${placed} interpreter functions placed.`);
}

// Verify the layout in the linked image. In particular, a show or DMA
// buffer in the main stack's DRAM would starve the network and storage.
export function auditMemory(symbols) {
  const rows = [];
  for (const line of symbols.split(/\r?\n/)) {
    const match = line.match(/^([0-9a-f]+) (?:([0-9a-f]+) )?\w (.+)$/);
    if (match) rows.push({ address: Number.parseInt(match[1], 16),
      size: Number.parseInt(match[2] ?? '0', 16), name: match[3].trim() });
  }
  function requireSymbol(pattern) {
    const row = rows.find(({ name }) => pattern.test(name));
    if (!row) throw new Error('Missing firmware symbol ' + pattern);
    return row;
  }
  function extent(pattern, bytes, start, limit) {
    const row = requireSymbol(pattern);
    if (row.address < start || row.address + row.size > limit || !row.size ||
        (bytes !== undefined && row.size !== bytes)) {
      throw new Error('Invalid firmware memory extent ' + JSON.stringify(row));
    }
    return row;
  }
  const show = extent(/^loader.*::SHOW$/, 65536, 0x3ffe7e30, 0x40000000);
  const dma = extent(/^loader.*::board::OUTPUT$/, 30240, 0x3ffe7e30, 0x40000000);
  if (show.address < dma.address + dma.size && dma.address < show.address + show.size) {
    throw new Error('Show and DMA overlap.');
  }
  const stackLow = requireSymbol(/^_stack_end_cpu0$/).address;
  const stackTop = requireSymbol(/^_stack_start_cpu0$/).address;
  if (stackTop <= stackLow) throw new Error('Empty core-0 stack.');
  const heap = extent(/^loader.*::HEAP$/, 62 * 1024, 0x3ffb0000, stackLow);
  const render = extent(/^loader.*::RENDER_STACK$/, undefined, 0x3ffb0000, stackLow);
  extent(/^donder_esp32.*::flash_pause::checkpoint$/, undefined, ...INSTRUCTION_RAM);
  for (const name of ['execute', 'evaluate', 'step']) {
    extent(new RegExp('^donder_runtime.*::interpreter::' + name + '$'), undefined, ...INSTRUCTION_RAM);
  }
  extent(/^<donder_machine.*::instruction::Instruction>::decode$/, undefined, ...INSTRUCTION_RAM);
  extent(/^<donder_machine.*::Instructions as .*>::next$/, undefined, ...INSTRUCTION_RAM);
  const rtc = ['POOL', 'PACKET', 'BUFFERS'].map(name =>
    extent(new RegExp('^donder_esp32.*::network::discovery::.*::.*::' + name + '$'), undefined,
      0x3ff80000, 0x3ff82000));
  const rtcBuffers = rtc.reduce((sum, row) => sum + row.size, 0);
  const iram = requireSymbol(/^_rwtext_end$/).address - INSTRUCTION_RAM[0];
  console.log('Linked memory (bytes)', { show: show.size, dma: dma.size, heap: heap.size,
    core0Stack: stackTop - stackLow, renderStorage: render.size, rtcBuffers, iram });
}

// The runtime is 32-bit: 64-bit integer and double-precision arithmetic are
// software routines on the ESP32. Clippy bans the types in its source; this
// catches what the compiler lowers to them anyway, in any runtime function.
// A function ends at its symbol size: literal pools for later functions follow
// some functions, and objdump decodes their addresses as instructions.
const PORTABLE = /^<?donder_(runtime|machine|values)(?:\[[0-9a-f]+\])?::/;
const WIDE_ROUTINES = new RegExp(`<(__(?:${[
  'multi3', 'divti3', 'udivti3', 'modti3', 'umodti3', 'ashlti3', 'ashrti3', 'lshrti3',
  'muldi3', 'divdi3', 'udivdi3', 'moddi3', 'umoddi3', 'ashldi3', 'ashrdi3', 'lshrdi3',
  'cmpdi2', 'ucmpdi2', 'negdi2', 'fixsfdi', 'fixunssfdi', 'floatdisf', 'floatundisf',
  'adddf3', 'subdf3', 'muldf3', 'divdf3', 'extendsfdf2', 'truncdfsf2', 'fixdfsi', 'fixunsdfsi',
  'fixdfdi', 'fixunsdfdi', 'floatsidf', 'floatunsidf', 'floatdidf', 'floatundidf',
  'eqdf2', 'nedf2', 'ltdf2', 'ledf2', 'gtdf2', 'gedf2', 'unorddf2',
].join('|')}))>`);

export function checkRuntimeWidth(nm, objdump) {
  const elf = join(directory, 'target/xtensa-esp32-none-elf/release/loader');
  const symbols = spawnSync(nm, ['--defined-only', '--print-size', elf], { encoding: 'utf8', maxBuffer: 64 * 1024 * 1024 });
  if (symbols.error) throw symbols.error;
  if (symbols.status !== 0) throw new Error(`nm failed (${symbols.status}).`);
  const sizes = new Map();
  for (const line of symbols.stdout.split(/\r?\n/)) {
    const match = line.match(/^([0-9a-f]+) ([0-9a-f]+) [tT] /);
    if (match) {
      const address = Number.parseInt(match[1], 16);
      sizes.set(address, Math.max(sizes.get(address) ?? 0, Number.parseInt(match[2], 16)));
    }
  }
  const listed = spawnSync(objdump, ['--disassemble', '--demangle', '--no-show-raw-insn', elf], { encoding: 'utf8', maxBuffer: 512 * 1024 * 1024 });
  if (listed.error) throw listed.error;
  if (listed.status !== 0) throw new Error(`objdump failed (${listed.status}).`);
  return auditWidth(sizes, listed.stdout);
}

export function auditWidth(sizes, disassembly) {
  const counts = { runtime: 0, machine: 0, values: 0 };
  let current = null;
  let end = 0;
  const wide = new Set();
  for (const line of disassembly.split(/\r?\n/)) {
    const header = line.match(/^([0-9a-f]+) <(.+)>:$/);
    if (header) {
      current = header[2].match(PORTABLE);
      if (current === null) continue;
      const start = Number.parseInt(header[1], 16);
      const size = sizes.get(start);
      if (!size) throw new Error(`No symbol size for runtime function ${header[2]}.`);
      end = start + size;
      continue;
    }
    if (current === null) continue;
    const address = line.match(/^\s*([0-9a-f]+):/);
    if (address === null || Number.parseInt(address[1], 16) >= end) continue;
    counts[current[1]]++;
    const call = line.match(WIDE_ROUTINES);
    if (call) wide.add(`${current.input} calls ${call[1]}`);
  }
  if (wide.size > 0) throw new Error(`Runtime code uses 64-bit or double-precision arithmetic:\n${[...wide].join('\n')}`);
  for (const [name, count] of Object.entries(counts)) {
    if (!count) throw new Error('No instructions audited for donder-' + name);
  }
  console.log('Portable instructions checked for wide calls', counts);
  return counts;
}
