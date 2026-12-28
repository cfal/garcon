import { readdir, rm } from 'node:fs/promises';
import { resolve } from 'node:path';
import { stripVTControlCharacters } from 'node:util';

const root = resolve(import.meta.dir, '..');
const BUSY_DMG_PATTERN = /failed to bundle project: error running bundle_dmg\.sh:[^\r\n]*hdiutil: create failed - Resource busy/;
const RW_DMG_PATTERN = /^rw\..*\.dmg$/;
const MAX_BUNDLE_RETRIES = 2;
const RETRY_DELAY_MS = 5000;
const nonZero = code => (code === 0 ? 1 : code);

export function isBusyDmgFailure(output) {
  return BUSY_DMG_PATTERN.test(stripVTControlCharacters(output));
}

export async function removeTemporaryDmgs(directory) {
  let entries;
  try {
    entries = await readdir(directory, { withFileTypes: true });
  } catch (error) {
    if (error && error.code === 'ENOENT') return;
    throw error;
  }
  await Promise.all(entries
    .filter(entry => entry.isFile() && RW_DMG_PATTERN.test(entry.name))
    .map(entry => rm(resolve(directory, entry.name), { force: true })));
}

export async function runCommand(args, options = {}) {
  const {
    capture = false,
    spawn = (command, opts) => Bun.spawn(command, opts),
    writeOut = bytes => process.stdout.write(bytes),
    writeErr = bytes => process.stderr.write(bytes),
    cwd = root,
  } = options;
  const child = spawn(['bun', 'run', 'tauri', ...args], {
    cwd,
    stdout: capture ? 'pipe' : 'inherit',
    stderr: capture ? 'pipe' : 'inherit',
  });
  if (!capture) {
    const code = await child.exited;
    return { code: code === 0 ? 0 : code || 1, output: '' };
  }
  const stdoutChunks = [];
  const stderrChunks = [];
  const pump = async (stream, target, write) => {
    const reader = stream.getReader();
    try {
      while (true) {
        const { done, value } = await reader.read();
        if (done) break;
        const bytes = Buffer.from(value);
        target.push(bytes);
        write(bytes);
      }
    } finally {
      reader.releaseLock();
    }
  };
  await Promise.all([
    pump(child.stdout, stdoutChunks, writeOut),
    pump(child.stderr, stderrChunks, writeErr),
  ]);
  const code = await child.exited;
  const output = `${Buffer.concat(stdoutChunks).toString('utf8')}\n${Buffer.concat(stderrChunks).toString('utf8')}`;
  return { code: code === 0 ? 0 : code || 1, output };
}

export async function packageBundles(options) {
  const {
    target,
    bundles,
    platform = process.platform,
    cargoTargetDir,
    run = runCommand,
    wait = ms => Bun.sleep(ms),
    clean = removeTemporaryDmgs,
    delayMs = RETRY_DELAY_MS,
  } = options;
  if (!target || !bundles) throw new Error('target and bundles are required');

  const targetRoot = resolve(root, cargoTargetDir || process.env.CARGO_TARGET_DIR || 'src-tauri/target');
  const macosBundleDir = resolve(targetRoot, target, 'release', 'bundle', 'macos');
  const bundlesCanRepeat = platform === 'darwin' && bundles.split(/[\s,]+/).includes('dmg');
  const canRepeat = result => bundlesCanRepeat && isBusyDmgFailure(result.output);
  const runOptions = { capture: bundlesCanRepeat };

  const buildArgs = ['build', '--ci', '--no-sign', '--target', target, '--bundles', bundles, '--', '--locked'];
  let result = await run(buildArgs, runOptions);
  if (result.code === 0) return 0;

  for (let repeat = 0; repeat < MAX_BUNDLE_RETRIES && canRepeat(result); repeat++) {
    await wait(delayMs);
    await clean(macosBundleDir);
    result = await run(['bundle', '--ci', '--no-sign', '--target', target, '--bundles', bundles], runOptions);
    if (result.code === 0) return 0;
  }
  return nonZero(result.code);
}

if (import.meta.main) {
  const [target, bundles, ...extra] = Bun.argv.slice(2);
  if (!target || !bundles || extra.length > 0) {
    console.error('usage: bun scripts/bundle.js <target> <bundles>');
    process.exitCode = 2;
  } else {
    process.exitCode = await packageBundles({ target, bundles });
  }
}
