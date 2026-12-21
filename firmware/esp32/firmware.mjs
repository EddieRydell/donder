import { checkLoaderLayout, checkRuntimeWidth } from './audit.mjs';
import { spawnSync } from 'node:child_process';
import { existsSync, statSync, mkdirSync } from 'node:fs';
import { delimiter, join, resolve } from 'node:path';

const directory = import.meta.dirname;
const root = resolve(directory, '../..');

function requiredPath(name, directoryOnly = false) {
  const value = process.env[name];
  if (!value || !existsSync(value) || (directoryOnly && !statSync(value).isDirectory())) {
    throw new Error(`Set ${name} to an existing ${directoryOnly ? 'directory' : 'library file or directory'}. See firmware/esp32/README.md.`);
  }
  return resolve(value);
}

function main() {
  const [mode, ...args] = process.argv.slice(2);
  if (mode === 'storage-test' && args.length === 0) {
    // Device storage builds for the host, against native libclang.
    const result = spawnSync('cargo', ['test', '--manifest-path', 'firmware/esp32/Cargo.toml', '-p', 'donder-device-storage', '-p', 'donder-esp32', '--lib', '--locked'], {
      cwd: root,
      stdio: 'inherit',
      env: { ...process.env, LIBCLANG_PATH: requiredPath('DONDER_HOST_LIBCLANG_PATH'), CARGO_TARGET_DIR: join(root, 'target/storage-host') },
    });
    if (result.error) throw result.error;
    if (result.status !== 0) throw new Error(`cargo test failed (${result.signal ?? result.status}).`);
    return;
  }
  const digQuad = mode === 'build' && args.length === 2 && args[0] === '--board' && args[1] === 'dig-quad';
  if ((mode !== 'build' && mode !== 'cargo') || (mode === 'build' && args.length > 0 && !digQuad) || (mode === 'cargo' && args.length === 0)) {
    throw new Error('Usage: pnpm firmware:build [--board dig-quad] | pnpm firmware:cargo <cargo arguments> | pnpm storage:test');
  }
  const library = requiredPath('DONDER_ESP_LIBCLANG_PATH');
  const compilerBin = requiredPath('DONDER_ESP_TOOLCHAIN_BIN', true);
  const compiler = join(compilerBin, process.platform === 'win32' ? 'xtensa-esp32-elf-gcc.exe' : 'xtensa-esp32-elf-gcc');
  if (!existsSync(compiler)) throw new Error(`ESP32 compiler not found: ${compiler}`);
  const env = { ...process.env };
  // Windows environment names are case-insensitive; avoid competing Path/PATH keys.
  const pathKey = Object.keys(env).find((key) => process.platform === 'win32' ? key.toUpperCase() === 'PATH' : key === 'PATH');
  const inheritedPath = pathKey === undefined ? '' : env[pathKey];
  if (pathKey !== undefined) delete env[pathKey];
  env.PATH = compilerBin + delimiter + inheritedPath;
  env.LIBCLANG_PATH = library;
  env.CARGO_TARGET_DIR = join(directory, 'target');

  function run(command, arguments_) {
    const result = spawnSync(command, arguments_, { cwd: directory, env, stdio: 'inherit' });
    if (result.error) throw result.error;
    if (result.status !== 0) throw new Error(`${command} failed (${result.signal ?? result.status}).`);
  }

  if (mode === 'cargo') {
    run('cargo', ['+esp', ...args]);
    return;
  }
  // Check packaging tooling before starting a potentially lengthy build.
  run('espflash', ['--version']);
  run('cargo', ['+esp', 'build', '--release', '--bin', 'loader', ...(digQuad ? ['--features', 'dig-quad'] : []), '--locked']);
  const nm = join(compilerBin, process.platform === 'win32' ? 'xtensa-esp32-elf-nm.exe' : 'xtensa-esp32-elf-nm');
  checkLoaderLayout(nm);
  checkRuntimeWidth(nm, join(compilerBin, process.platform === 'win32' ? 'xtensa-esp32-elf-objdump.exe' : 'xtensa-esp32-elf-objdump'));
  const output = join(root, 'target/firmware');
  mkdirSync(output, { recursive: true });
  const image = join(output, 'donder-esp32.bin');
  run('espflash', ['save-image', '--skip-update-check', '--chip', 'esp32', '--flash-size', '4mb', '--flash-mode', 'dio', '--flash-freq', '40mhz', '--xtal-freq', '40mhz', '--partition-table', 'partitions.csv', '--target-app-partition', 'factory', '--merge', '--skip-padding', 'target/xtensa-esp32-none-elf/release/loader', image]);
  console.log(`Controller firmware: ${image}`);
}

try {
  main();
} catch (error) {
  console.error(error.message);
  process.exitCode = 1;
}
