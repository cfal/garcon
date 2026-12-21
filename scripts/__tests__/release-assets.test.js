import { expect, test } from 'bun:test';
import { lstat, mkdir, mkdtemp, readFile, readdir, rename, rm, symlink, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { assembleRelease, releaseInputs, verifyRelease } from '../release-assets.js';
import { rustBundleBinaries, sha256File, shippedRustProfile, staticExecutorName } from '../rust-packaging.js';
import { inspectArtifact, targets } from '../../native/scripts/distribution.js';

const muslExecutor = staticExecutorName('musl');
const staticInventory = [muslExecutor, `${muslExecutor}.sha256`];

function command(args, cwd) {
  const result = Bun.spawnSync(args, { cwd, stdout: 'pipe', stderr: 'pipe' });
  if (result.exitCode) throw new Error(result.stderr.toString());
  return result.stdout.toString().trim();
}

async function writeFiles(root, files) {
  for (const [file, content] of Object.entries(files)) {
    await mkdir(dirname(join(root, file)), { recursive: true });
    await writeFile(join(root, file), content);
  }
}

async function writeBundleSums(root, files) {
  const lines = [];
  for (const file of files) lines.push(`${await sha256File(join(root, file))}  ${file}\n`);
  await writeFile(join(root, 'SHA256SUMS'), lines.join(''));
}

const bundleFiles = {
  ...Object.fromEntries(rustBundleBinaries.map(name => [`bin/${name}`, `synthetic ${name}`])),
  'bin/garcon-web.tar': 'synthetic archive',
};

async function writeStaticSum(folder, name = muslExecutor) {
  const digest = await sha256File(join(folder, name));
  await writeFile(join(folder, `${name}.sha256`), `${digest}  ${name}\n`);
}

async function fixture(run) {
  const directory = await mkdtemp(join(tmpdir(), 'garcon-release-'));
  try {
    await writeFile(join(directory, 'package.json'), '{"version":"0.4.0"}');
    await writeFile(join(directory, 'LICENSE'), 'Synthetic license\n');
    command(['git', 'init', '-q'], directory);
    command(['git', 'add', 'package.json', 'LICENSE'], directory);
    command(['git', '-c', 'user.name=Fixture', '-c', 'user.email=fixture@example.invalid',
      '-c', 'commit.gpgsign=false', 'commit', '-qm', 'Synthetic release'], directory);
    const sourceCommit = command(['git', 'rev-parse', 'HEAD'], directory);
    const input = join(directory, 'input');
    const output = join(directory, 'output');
    for (const entry of releaseInputs('0.4.0')) {
      if (entry.kind === 'server-bundle') {
        const folder = join(input, entry.artifact);
        await writeFiles(folder, bundleFiles);
        await writeBundleSums(folder, Object.keys(bundleFiles));
        continue;
      }
      if (entry.binary) {
        const folder = join(input, entry.artifact);
        const name = entry.binary;
        await writeFiles(folder, { [name]: `synthetic ${name}` });
        await writeStaticSum(folder, name);
        continue;
      }
      const folder = join(input, entry.artifact, 'nested');
      await mkdir(folder, { recursive: true });
      const target = targets[entry.target];
      const artifacts = [];
      for (const format of target.formats) {
        const bytes = Buffer.alloc(1024);
        if (format === 'deb') bytes.write('!<arch>\n');
        if (format === 'nsis') bytes.write('MZ');
        if (format === 'dmg') bytes.write('koly', 512);
        if (format === 'appimage') {
          bytes.set([0x7f, 0x45, 0x4c, 0x46]);
          bytes.set([0x41, 0x49, 2], 8);
        }
        if (['apk', 'simulator'].includes(format)) bytes.set([0x50, 0x4b, 3, 4]);
        const path = join(folder, `synthetic.${format}`);
        await writeFile(path, bytes);
        const artifact = await inspectArtifact(path, format);
        if (format === 'apk') artifact.signerCertificateSha256 = 'ab'.repeat(32);
        artifacts.push(artifact);
      }
      await writeFile(join(folder, `distribution-${entry.target}.json`), JSON.stringify({
        schemaVersion: 1, version: '0.4.0', target: entry.target,
        distribution: 'preview-only', releaseAllowed: false,
        signing: entry.target === 'android' ? 'ephemeral-debug-key-not-stable' : 'unsigned-not-distribution-verified',
        runtimeGate: target.runtime, runtimeResult: 'not-attested-by-artifact-validation',
        releaseBlockers: target.blockers, artifacts,
      }));
    }
    await run({ input, output, directory, sourceCommit, version: '0.4.0', repository: 'synthetic/project' });
  } finally { await rm(directory, { recursive: true, force: true }); }
}

test('assembles exact archives, preserves preview manifests, and checksums final bytes', () => fixture(async options => {
  const manifest = await assembleRelease(options);
  expect(manifest.sourceCommit).toBe(options.sourceCommit);
  expect(manifest.artifacts).toHaveLength(13);
  expect(await readdir(options.output)).toHaveLength(15);
  expect(await verifyRelease(options.output, options)).toEqual(manifest);
  command(['sha256sum', '--check', '--strict', 'SHA256SUMS'], options.output);
  const checksumFiles = (await readFile(join(options.output, 'SHA256SUMS'), 'utf8'))
    .trimEnd().split('\n').map(line => line.split('  ')[1]);
  expect(checksumFiles).toEqual([...checksumFiles].sort((a, b) => a.localeCompare(b)));
  const native = releaseInputs('0.4.0').find(entry => entry.target === 'android');
  expect(command(['unzip', '-Z1', join(options.output, native.archive)], options.directory).split('\n'))
    .toEqual(['distribution-android.json', 'synthetic.apk', 'LICENSE']);
  const archived = command(['unzip', '-p', join(options.output, native.archive), 'distribution-android.json'], options.directory);
  expect(JSON.parse(archived).releaseAllowed).toBe(false);
  const source = command(['tar', '-tzf', join(options.output, 'garcon-v0.4.0-source.tar.gz')], options.directory);
  expect(source).toContain('garcon-v0.4.0/package.json');
  expect(source).not.toContain('input/');
  for (const libc of ['glibc', 'musl']) {
    const [linux, staticExecutor] = releaseInputs('0.4.0').filter(entry => entry.libc === libc);
    const name = staticExecutorName(libc);
    const extracted = join(options.directory, libc);
    await mkdir(extracted);
    for (const entry of [linux, staticExecutor]) {
      command(['tar', '-xzf', join(options.output, entry.archive), '-C', extracted], options.directory);
      const path = join(extracted, entry.artifact, 'bundle-manifest.json');
      expect(JSON.parse(await readFile(path, 'utf8'))).toEqual({
        version: options.version, tag: `v${options.version}`, repository: options.repository,
        sourceCommit: options.sourceCommit, kind: entry.kind, libc,
      });
    }
    const bundle = join(extracted, linux.artifact);
    for (const name of rustBundleBinaries) expect((await lstat(join(bundle, 'bin', name))).mode & 0o777).toBe(0o755);
    command(['sha256sum', '--check', '--strict', 'SHA256SUMS'], bundle);
    expect(await readdir(bundle)).not.toContain('web');
    expect((await lstat(join(bundle, 'bin/garcon-web.tar'))).mode & 0o777).toBe(0o644);
    expect((await readdir(join(bundle, 'bin'))).sort()).toEqual([...rustBundleBinaries, 'garcon-web.tar'].sort());
    expect(await readFile(join(bundle, 'bin/garcon-web.tar'), 'utf8')).toBe(bundleFiles['bin/garcon-web.tar']);
    expect(await readFile(join(bundle, 'LICENSE'), 'utf8')).toBe('Synthetic license\n');
    const executor = join(extracted, staticExecutor.artifact);
    expect((await lstat(join(executor, name))).mode & 0o777).toBe(0o755);
    command(['sha256sum', '--check', '--strict', `${name}.sha256`], executor);
    expect((await readdir(executor)).sort()).toEqual(['LICENSE', 'bundle-manifest.json', name, `${name}.sha256`]);
  }
  for (const [prefix, kind] of [['garcon', 'server-bundle'], ['garcon-executor', 'executor']]) {
    const name = `${prefix}-v0.4.0-darwin-arm64`;
    const directory = join(options.directory, name);
    command(['tar', '-xzf', join(options.output, `${name}.tar.gz`)], options.directory);
    expect(JSON.parse(await readFile(join(directory, 'bundle-manifest.json'), 'utf8'))).toEqual({
      version: options.version, tag: 'v0.4.0', repository: options.repository, sourceCommit: options.sourceCommit,
      kind, target: 'aarch64-apple-darwin', linkage: 'dynamic',
    });
    const full = kind === 'server-bundle';
    const binary = 'garcon-executor-darwin-arm64';
    for (const file of full ? rustBundleBinaries.map(bin => `bin/${bin}`) : [binary]) {
      expect((await lstat(join(directory, file))).mode & 0o777).toBe(0o755);
    }
    command(['sha256sum', '--check', '--strict', full ? 'SHA256SUMS' : `${binary}.sha256`], directory);
  }
  for (const mismatch of [{ sourceCommit: 'b'.repeat(40) }, { repository: 'another/project' }, { version: '0.4.1' }]) {
    await expect(verifyRelease(options.output, { ...options, ...mismatch })).rejects.toThrow('inventory or source');
  }
  await writeFile(join(options.output, 'unexpected'), 'extra');
  await expect(verifyRelease(options.output, options)).rejects.toThrow('inventory or source');
  await rm(join(options.output, 'unexpected'));
  await writeFile(join(options.output, 'SHA256SUMS'), 'modified checksums');
  await expect(verifyRelease(options.output, options)).rejects.toThrow('checksums differ');
  await writeFile(join(options.output, manifest.artifacts[0].file), 'modified archive');
  await expect(verifyRelease(options.output, options)).rejects.toThrow('hash/size mismatch');
}));

test.each([
  ['correct artifacts', undefined, async () => {}],
  ['static artifact in the bundle slot', 'Malformed Rust bundle SHA256SUMS', async ({ bundle, executor }) => {
    await rm(bundle, { recursive: true });
    await rename(executor, bundle);
  }],
  ['missing checksummed web file', 'Rust bundle files differ from its SHA256SUMS', async ({ bundle }) => {
    await rm(join(bundle, 'bin/garcon-web.tar'));
  }],
  ['damaged static executor', 'Standalone executor checksum mismatch', async ({ executor }) => {
    await writeFile(join(executor, muslExecutor), 'changed');
  }],
])('stages PR distribution inputs only after verification: %s', (_name, error, plant) => fixture(async ({ directory, input }) => {
  const [bundleInput, , , staticInput] = releaseInputs('0.4.0');
  const bundle = join(input, bundleInput.artifact);
  const executor = join(input, staticInput.artifact);
  const hostDir = join(directory, 'target', shippedRustProfile);
  const executorDir = join(directory, 'dist/rust-static-executor');
  await writeFiles(hostDir, { 'examples/ipc-restart-probe': 'prebuilt probe' });
  await plant({ bundle, executor });
  const script = join(import.meta.dir, '../stage-rust-dist-inputs.js');
  const result = Bun.spawnSync([process.execPath, script, bundle, executor], { cwd: directory, stdout: 'pipe', stderr: 'pipe' });
  if (error) {
    expect(result.exitCode).not.toBe(0);
    expect(result.stderr.toString()).toContain(error);
    expect(await readdir(hostDir)).toEqual(['examples']);
    await expect(readdir(executorDir)).rejects.toMatchObject({ code: 'ENOENT' });
    return;
  }
  expect(result.stderr.toString()).toBe('');
  expect(result.exitCode).toBe(0);
  expect((await readdir(hostDir)).sort()).toEqual([...rustBundleBinaries, 'examples'].sort());
  expect(await readFile(join(hostDir, 'examples/ipc-restart-probe'), 'utf8')).toBe('prebuilt probe');
  for (const name of rustBundleBinaries) {
    expect(await readFile(join(hostDir, name))).toEqual(await readFile(join(bundle, 'bin', name)));
    expect((await lstat(join(hostDir, name))).mode & 0o777).toBe(0o755);
  }
  expect((await readdir(executorDir)).sort()).toEqual(staticInventory);
  for (const name of staticInventory) {
    expect(await readFile(join(executorDir, name))).toEqual(await readFile(join(executor, name)));
  }
  expect((await lstat(join(executorDir, muslExecutor))).mode & 0o777).toBe(0o755);
}));

test.each([
  ['an empty web archive', 'Empty or non-regular release file', async folder => {
    await writeFile(join(folder, 'bin/garcon-web.tar'), '');
    await writeBundleSums(folder, Object.keys(bundleFiles));
  }],
  ['a checksummed loose web tree', 'Invalid Rust bundle layout', async folder => {
    await writeFiles(folder, { 'web/build/index.html': 'loose' });
    await writeBundleSums(folder, [...Object.keys(bundleFiles), 'web/build/index.html']);
  }],
  ['an unlisted file', 'differ from its SHA256SUMS', async folder => writeFile(join(folder, 'bin/extra.js'), 'extra')],
  ['a duplicate checksum entry', 'Duplicate Rust bundle SHA256SUMS entry: bin/garcon-cli', async folder => {
    const sums = await readFile(join(folder, 'SHA256SUMS'), 'utf8');
    const line = sums.split('\n').find(entry => entry.endsWith('  bin/garcon-cli'));
    await writeFile(join(folder, 'SHA256SUMS'), `${sums}${line}\n`);
  }],
  ['a blank checksum line', 'Malformed Rust bundle SHA256SUMS', async folder => {
    const sums = await readFile(join(folder, 'SHA256SUMS'), 'utf8');
    await writeFile(join(folder, 'SHA256SUMS'), sums.replace('\n', '\n\n'));
  }],
  ['a modified binary', 'checksum mismatch: bin/garcon-controller', async folder => writeFile(join(folder, 'bin/garcon-controller'), 'changed')],
  ['a missing binary', 'Invalid Rust bundle layout', async folder => {
    await rm(join(folder, 'bin/garcon-cli'));
    await writeBundleSums(folder, Object.keys(bundleFiles).filter(file => file !== 'bin/garcon-cli'));
  }],
  ['an empty binary', 'Empty or non-regular release file', async folder => {
    await writeFile(join(folder, 'bin/garcon-cli'), '');
    await writeBundleSums(folder, Object.keys(bundleFiles));
  }],
  ['a symlinked binary', 'Non-regular release input', async (folder, directory) => {
    await rm(join(folder, 'bin/garcon-cli'));
    await symlink(join(directory, 'LICENSE'), join(folder, 'bin/garcon-cli'));
  }],
])('rejects a Rust bundle with %s', (_name, message, mutate) => fixture(async options => {
  await mutate(join(options.input, releaseInputs('0.4.0')[0].artifact), options.directory);
  await expect(assembleRelease(options)).rejects.toThrow(message);
}));

test.each([
  ['a missing checksum', 'Invalid standalone executor artifact', async folder => rm(join(folder, `${muslExecutor}.sha256`))],
  ['an extra binary', 'Invalid standalone executor artifact', async folder => writeFile(join(folder, 'extra'), 'extra')],
  ['a renamed binary', 'Invalid standalone executor artifact', async folder => {
    await rename(join(folder, muslExecutor), join(folder, 'garcon-executor'));
  }],
  ['a stale checksum', 'Standalone executor checksum mismatch', async folder => writeFile(join(folder, muslExecutor), 'changed')],
  ['an empty binary', 'Empty or non-regular release file', async folder => {
    await writeFile(join(folder, muslExecutor), '');
    await writeStaticSum(folder);
  }],
])('rejects a static executor with %s', (_name, message, mutate) => fixture(async options => {
  await mutate(join(options.input, releaseInputs('0.4.0')[3].artifact));
  await expect(assembleRelease(options)).rejects.toThrow(message);
}));

test.each([
  ['missing payload', 'Expected one native file', async ({ folder }) => rm(join(folder, 'synthetic.apk'))],
  ['extra payload', 'Unexpected or duplicate native files', async ({ folder }) => writeFile(join(folder, 'unexpected'), 'extra')],
  ['symlink', 'Non-regular release input', async ({ folder, directory }) => {
    await rm(join(folder, 'synthetic.apk'));
    await symlink(join(directory, 'LICENSE'), join(folder, 'synthetic.apk'));
  }],
  ['duplicate payload', 'Expected one native file', async ({ folder }) => {
    await mkdir(join(folder, 'duplicate'));
    await writeFile(join(folder, 'duplicate', 'synthetic.apk'), 'duplicate');
  }],
  ['hash mismatch', 'hash/size mismatch', ({ manifest }) => { manifest.artifacts[0].sha256 = '00'.repeat(32); }],
  ['version mismatch', 'Invalid preview manifest', ({ manifest }) => { manifest.version = '0.3.4'; }],
  ['production status', 'Invalid preview manifest', ({ manifest }) => { manifest.releaseAllowed = true; }],
  ['wrong format', 'Invalid preview manifest', ({ manifest }) => { manifest.artifacts[0].format = 'deb'; }],
  ['unsafe filename', 'Unsafe native artifact filename', ({ manifest }) => { manifest.artifacts[0].file = '../synthetic.apk'; }],
  ['padded filename', 'Unsafe native artifact filename', ({ manifest }) => { manifest.artifacts[0].file += '\n'; }],
  ['missing signer', 'Missing verified Android signer', ({ manifest }) => { delete manifest.artifacts[0].signerCertificateSha256; }],
])('rejects native %s', (_name, message, mutate) => fixture(async options => {
  const folder = join(options.input, 'garcon-native-android-build-only-debug', 'nested');
  const path = join(folder, 'distribution-android.json');
  const manifest = JSON.parse(await readFile(path, 'utf8'));
  await mutate({ folder, directory: options.directory, manifest });
  await writeFile(path, JSON.stringify(manifest));
  await expect(assembleRelease(options)).rejects.toThrow(message);
}));

test('rejects mismatched source versions and nonempty output directories', () => fixture(async options => {
  await expect(assembleRelease({ ...options, version: '0.4.1' })).rejects.toThrow('Source archive version');
  await mkdir(options.output);
  await writeFile(join(options.output, 'existing'), 'preserve');
  await expect(assembleRelease(options)).rejects.toThrow('must be empty');
  expect(await readFile(join(options.output, 'existing'), 'utf8')).toBe('preserve');
}));

test('rejects whitespace-padded release identities before packaging', () => fixture(async options => {
  for (const padding of ['\n', '\r\n', ' ', '\u00a0', '\ufeff', '\u2028']) {
    await expect(assembleRelease({ ...options, repository: options.repository + padding }))
      .rejects.toThrow('Invalid release repository');
    await expect(assembleRelease({ ...options, sourceCommit: options.sourceCommit + padding }))
      .rejects.toThrow('Release source must be a full commit SHA');
  }
}));
