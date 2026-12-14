import { execFileSync } from 'node:child_process';
import { createReadStream } from 'node:fs';
import { createHash, randomUUID } from 'node:crypto';
import fs from 'node:fs/promises';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { isRecord, parseWellFormedJson } from '../contract/json.js';
import { RUNTIME_BASE_PATH_TOKEN } from '../contract/runtime-shell.js';

const scriptsDir = path.dirname(fileURLToPath(import.meta.url));
export const repoRoot = path.resolve(scriptsDir, '..');
export const webBuildDir = path.join(repoRoot, 'web', 'build');
export const webBuildMarker = path.join(webBuildDir, '.garcon-build-input-hash');
const webBuildMarkerVersion = 2;
const tarBlockBytes = 512;
const tarEndBytes = 2 * tarBlockBytes;
const webBuildEnvironmentPrefixes = ['PUBLIC_', 'VITE_'];
const webBuildIgnoredInputPaths = new Set([
  path.join(repoRoot, 'web', 'src', 'lib', 'paraglide'),
]);

export const webBuildInputs = [
  path.join(repoRoot, 'scripts', 'build-web.js'),
  path.join(repoRoot, 'scripts', 'web-build-cache.js'),
  path.join(repoRoot, 'scripts', 'runtime-shell.ts'),
  path.join(repoRoot, 'contract'),
  path.join(repoRoot, 'web', '.env'),
  path.join(repoRoot, 'web', '.env.local'),
  path.join(repoRoot, 'web', '.env.production'),
  path.join(repoRoot, 'web', '.env.production.local'),
  path.join(repoRoot, 'web', 'messages'),
  path.join(repoRoot, 'web', 'src'),
  path.join(repoRoot, 'web', 'static'),
  path.join(repoRoot, 'bun.lock'),
  path.join(repoRoot, 'patches'),
  path.join(repoRoot, 'web', 'codemirror-chunks.ts'),
  path.join(repoRoot, 'web', 'codemirror-packages.ts'),
  path.join(repoRoot, 'web', 'package.json'),
  path.join(repoRoot, 'web', 'project.inlang', 'settings.json'),
  path.join(repoRoot, 'web', 'scripts', 'eager-assets.ts'),
  path.join(repoRoot, 'web', 'scripts', 'report-eager-assets.ts'),
  path.join(repoRoot, 'web', 'tsconfig.json'),
  path.join(repoRoot, 'web', 'vite.config.ts'),
];

export function productionWebBuildEnvironment(environment = process.env) {
  return { ...environment, NODE_ENV: 'production' };
}

async function collectFiles(inputPath, rootPath, inputIndex, files, ignoredPaths) {
  if (ignoredPaths.has(inputPath)) return;
  const stat = await fs.stat(inputPath).catch(() => null);
  if (!stat) return;
  if (stat.isFile()) {
    files.push({
      absolutePath: inputPath,
      inputIndex,
      relativePath: path.relative(rootPath, inputPath),
    });
    return;
  }
  if (!stat.isDirectory()) return;

  const entries = await fs.readdir(inputPath, { withFileTypes: true });
  for (const entry of entries) {
    if (entry.name === 'node_modules' || entry.name === '.svelte-kit' || entry.name === 'build') {
      continue;
    }
    await collectFiles(
      path.join(inputPath, entry.name),
      rootPath,
      inputIndex,
      files,
      ignoredPaths,
    );
  }
}

function buildEnvironmentEntries(environment) {
  const entries = [['NODE_ENV', environment.NODE_ENV ?? 'production']];
  entries.push(...Object.entries(environment).filter(([key, value]) => {
    return value !== undefined
      && webBuildEnvironmentPrefixes.some((prefix) => key.startsWith(prefix));
  }));
  return entries.sort(([left], [right]) => left.localeCompare(right));
}

export async function computeWebBuildHash(
  inputs = webBuildInputs,
  environment = process.env,
  ignoredPaths = webBuildIgnoredInputPaths,
) {
  const files = [];
  for (const [index, inputPath] of inputs.entries()) {
    await collectFiles(inputPath, inputPath, index, files, ignoredPaths);
  }
  files.sort((left, right) => {
    return left.inputIndex - right.inputIndex
      || left.relativePath.localeCompare(right.relativePath);
  });

  const hash = createHash('sha256');
  for (const file of files) {
    hash.update(`${file.inputIndex}:${file.relativePath}\0`);
    hash.update(await fs.readFile(file.absolutePath));
    hash.update('\0');
  }
  for (const [key, value] of buildEnvironmentEntries(environment)) {
    hash.update(`environment:${key}\0${value}\0`);
  }
  return hash.digest('hex');
}

async function listBuildAssets(buildDir, markerPath) {
  const assets = [];
  const hardLinks = new Set();

  async function collect(directory) {
    const entries = await fs.readdir(directory, { withFileTypes: true });
    for (const entry of entries) {
      const absolutePath = path.join(directory, entry.name);
      if (entry.isDirectory()) {
        await collect(absolutePath);
        continue;
      }
      if (!entry.isFile()) throw new Error(`Unsupported web asset: ${absolutePath}`);
      if (absolutePath === markerPath) continue;

      const assetPath = path.relative(buildDir, absolutePath).split(path.sep).join('/');
      if (!isSafeAssetPath(assetPath)) throw new Error(`Unsafe web asset path: ${assetPath}`);
      const stat = await fs.stat(absolutePath, { bigint: true });
      if (stat.nlink > 1n) {
        const identity = `${stat.dev}:${stat.ino}`;
        if (hardLinks.has(identity)) throw new Error(`Duplicate web asset hard link: ${assetPath}`);
        hardLinks.add(identity);
      }
      assets.push({ path: assetPath, size: Number(stat.size) });
    }
  }

  await collect(buildDir);
  return assets.sort((left, right) => Buffer.compare(Buffer.from(left.path), Buffer.from(right.path)));
}

function isSafeAssetPath(assetPath) {
  return typeof assetPath === 'string'
    && !assetPath.includes(':')
    && !assetPath.includes('\\')
    && assetPath.split('/').every((part) => part !== '' && part !== '.' && part !== '..');
}

function parseBuildMarker(contents) {
  try {
    const marker = JSON.parse(contents);
    if (
      marker?.version !== webBuildMarkerVersion
      || typeof marker.archiveHash !== 'string'
      || typeof marker.hash !== 'string'
      || !Array.isArray(marker.assets)
      || marker.assets.length === 0
      || marker.assets.some((asset) => {
        return !asset
          || !isSafeAssetPath(asset.path)
          || !Number.isSafeInteger(asset.size)
          || asset.size < 0;
      })
    ) {
      return null;
    }
    return marker;
  } catch {
    return null;
  }
}

async function hasRecordedBuildAssets(buildDir, assets) {
  const stats = await Promise.all(
    assets.map((asset) => fs.stat(
      path.join(buildDir, ...asset.path.split('/')),
    ).catch(() => null)),
  );
  return stats.every((stat, index) => stat?.isFile() && stat.size === assets[index].size);
}

function webArchivePath(buildDir) {
  return path.resolve(buildDir, '..', '..', 'garcon-web.tar');
}

async function archiveHash(file) {
  const hash = createHash('sha256');
  for await (const chunk of createReadStream(file)) hash.update(chunk);
  return hash.digest('hex');
}

async function validateTarLayout(file, assets) {
  let minimumSize = tarEndBytes;
  for (const { size } of assets) {
    const dataBlocks = Math.ceil(size / tarBlockBytes);
    minimumSize += (1 + dataBlocks) * tarBlockBytes;
  }
  if (file.size < minimumSize || file.size % tarBlockBytes !== 0
    || (await file.slice(file.size - tarEndBytes).bytes()).some((byte) => byte !== 0)) {
    throw new Error('Incomplete web archive');
  }
}

async function packWebAssets(buildDir, assets, temporary, tarCommand) {
  const sizes = new Map(assets.map(({ path, size }) => [path, size]));
  const names = assets.map(({ path }) => path);
  for (const [name, limit] of [
    ['index.html', 1024 * 1024],
    ['site.webmanifest', 256 * 1024],
    ['service-worker.js', Infinity],
  ]) {
    const size = sizes.get(name);
    if (!size || size > limit) throw new Error(`Invalid web asset size: ${name}`);
  }
  const output = path.relative(buildDir, temporary);
  const options = { cwd: buildDir, env: { ...process.env, TAR_OPTIONS: '', COPYFILE_DISABLE: '1' } };
  execFileSync(tarCommand, ['-cf', output, '--null', '-T', '-'], {
    ...options,
    input: Buffer.from(names.join('\0') + '\0'),
  });
  await validateTarLayout(Bun.file(temporary), assets);
  const listing = execFileSync(tarCommand, ['-tf', output], { ...options, encoding: 'utf8' });
  if (listing.replaceAll('\r\n', '\n') !== names.join('\n') + '\n') throw new Error('Unexpected web archive contents');

  const readText = (name) => {
    const size = sizes.get(name);
    const bytes = execFileSync(tarCommand, ['-xOf', output, name], {
      ...options,
      maxBuffer: size + 1,
    });
    if (bytes.length !== size) throw new Error(`Unexpected archived size: ${name}`);
    return new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(bytes);
  };
  validateRuntimeShell(readText('index.html'), sizes);
  const manifest = parseWellFormedJson(readText('site.webmanifest').replace(/^\uFEFF/, ''));
  if (!isRecord(manifest)) {
    throw new Error('Expected a JSON object in site.webmanifest');
  }
}

function validateRuntimeShell(shell, sizes) {
  if (!shell.includes(RUNTIME_BASE_PATH_TOKEN)) throw new Error('Missing runtime base path token');
  const references = new RegExp(`(["'])${RUNTIME_BASE_PATH_TOKEN}/(_app/[^"']*)\\1`, 'g');
  for (const [, , name] of shell.matchAll(references)) {
    if (!sizes.get(name)) throw new Error(`Missing or empty shell asset: ${name}`);
  }
}

export async function isWebBuildCurrent({
  buildDir = webBuildDir,
  environment = productionWebBuildEnvironment(),
  markerPath = webBuildMarker,
  inputs = webBuildInputs,
  sourcePath = path.join(repoRoot, 'web', 'src'),
} = {}) {
  const [sourceStat, markerContents] = await Promise.all([
    fs.stat(sourcePath).catch(() => null),
    fs.readFile(markerPath, 'utf8').catch(() => ''),
  ]);
  const archive = webArchivePath(buildDir);
  if (!sourceStat) {
    const stat = await fs.stat(archive).catch(() => null);
    if (!stat?.isFile()) return false;
    return stat.size >= tarBlockBytes + tarEndBytes && stat.size % tarBlockBytes === 0;
  }
  const marker = parseBuildMarker(markerContents);
  if (!marker || !await hasRecordedBuildAssets(buildDir, marker.assets)) return false;
  if (marker.archiveHash !== await archiveHash(archive).catch(() => null)) return false;
  return marker.hash === await computeWebBuildHash(inputs, environment);
}

export async function publishWebBuild({
  buildDir = webBuildDir,
  environment = productionWebBuildEnvironment(),
  hash,
  tarCommand = 'tar',
  markerPath = webBuildMarker,
  inputs = webBuildInputs,
} = {}) {
  const archive = webArchivePath(buildDir);
  const temporary = `${archive}.${randomUUID()}.tmp`;
  const temporaryMarker = `${temporary}.marker.tmp`;
  const assets = await listBuildAssets(buildDir, markerPath);
  try {
    await packWebAssets(buildDir, assets, temporary, tarCommand);
    const marker = {
      version: webBuildMarkerVersion,
      hash: hash ?? await computeWebBuildHash(inputs, environment),
      archiveHash: await archiveHash(temporary),
      assets,
    };
    await fs.writeFile(temporaryMarker, `${JSON.stringify(marker)}\n`);
    await fs.rename(temporaryMarker, markerPath);
    try {
      await fs.rename(temporary, archive);
    } catch (error) {
      await fs.rm(markerPath, { force: true });
      throw error;
    }
  } finally {
    await fs.rm(temporary, { force: true });
    await fs.rm(temporaryMarker, { force: true });
  }
}

export async function assertWebBuildCurrent(options = {}) {
  if (await isWebBuildCurrent(options)) return;
  throw new Error(
    'garcon-web.tar or staging is missing or stale for the current client sources, dependencies, patches, or build environment. ' +
      'Run `bun run build` from the repository root before browser tests. ' +
      'Do not use `bun run --cwd web build`; it does not record the Garcon build marker.',
  );
}

export function assertWebBuildInputsUnchanged(expectedHash, actualHash) {
  if (expectedHash === actualHash) return;
  throw new Error(
    'Web build inputs changed while the client was compiling. Run `bun run build` again before ' +
      'starting the server or browser tests.',
  );
}
