import { chmod, copyFile, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { bundleFiles, staticExecutorFiles } from './release-assets.js';
import { rustBundleBinaries, sha256File, staticExecutorName } from './rust-packaging.js';

const repository = 'cfal/garcon';
const root = resolve(import.meta.dir, '..');
const tag = 'canary';
const bundleName = 'garcon-canary-linux-x64.tar.gz';
const executorName = 'garcon-executor-canary-linux-x86_64-musl';
const checksumName = 'SHA256SUMS';
const expectedAssets = [bundleName, executorName, checksumName];

function run(args) {
  const result = Bun.spawnSync(args, { stdout: 'pipe', stderr: 'inherit' });
  if (result.exitCode !== 0) throw new Error(`${args[0]} ${args[1]} exited ${result.exitCode}`);
  return result.stdout.toString().trim();
}

export async function prepareCanary(bundle, executor, output) {
  const files = await bundleFiles(bundle);
  await staticExecutorFiles(executor);
  for (const name of rustBundleBinaries) await chmod(join(bundle, 'bin', name), 0o755);
  const license = files.includes('LICENSE') ? [] : ['-C', root, 'LICENSE'];
  run(['tar', '--sort=name', '--owner=0', '--group=0', '--numeric-owner', '-czf',
    join(output, bundleName), '-C', bundle, '.', ...license]);
  await copyFile(join(executor, staticExecutorName), join(output, executorName));
  await chmod(join(output, executorName), 0o755);
  const bundleHash = await sha256File(join(output, bundleName));
  const executorHash = await sha256File(join(output, executorName));
  await writeFile(join(output, checksumName), `${bundleHash}  ${bundleName}\n${executorHash}  ${executorName}\n`);
}

async function api(path, { method = 'GET', body, optional = false } = {}) {
  const response = await fetch(`https://api.github.com/repos/${repository}/${path}`, {
    method,
    headers: {
      Accept: 'application/vnd.github+json',
      Authorization: `Bearer ${process.env.GH_TOKEN}`,
      'Content-Type': 'application/json',
      'X-GitHub-Api-Version': '2022-11-28',
    },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  if (optional && response.status === 404) return null;
  if (!response.ok) throw new Error(`GitHub ${method} ${path}: HTTP ${response.status}: ${await response.text()}`);
  return response.status === 204 ? null : response.json();
}

async function listAssets(id) {
  const assets = [];
  for (let page = 1; ; page++) {
    const batch = await api(`releases/${id}/assets?per_page=100&page=${page}`);
    assets.push(...batch);
    if (batch.length < 100) return assets;
  }
}

async function releaseCanary(mode, bundle, executor) {
  if (!['publish', 'dry-run'].includes(mode) || !bundle || !executor) {
    throw new Error('Usage: bun scripts/release-canary.js <publish|dry-run> <bundle> <executor>');
  }
  const { GITHUB_REPOSITORY, GITHUB_EVENT_NAME, GITHUB_REF, GITHUB_SHA, GITHUB_RUN_ID, GH_TOKEN } = process.env;
  const dryRun = mode === 'dry-run';
  if (GITHUB_REPOSITORY !== repository || !GH_TOKEN || !/^[a-f0-9]{40}$/.test(GITHUB_SHA ?? '')
    || !/^\d+$/.test(GITHUB_RUN_ID ?? '')) throw new Error('Expected the canonical repository, a run, and its commit');
  if (!dryRun && (GITHUB_EVENT_NAME !== 'push' || GITHUB_REF !== 'refs/heads/main')) {
    throw new Error('Canary publication requires a push to main');
  }
  if (run(['git', 'rev-parse', 'HEAD']) !== GITHUB_SHA) throw new Error('Checkout does not match the build');

  const output = await mkdtemp(join(tmpdir(), 'garcon-canary-'));
  try {
    await prepareCanary(resolve(bundle), resolve(executor), output);
    const metadata = {
      tag_name: tag,
      name: 'Garcon Canary',
      prerelease: true,
      make_latest: 'false',
      body: [
        'Unsigned, unstable build of main. Use a versioned release for stable installs.',
        '',
        `Commit: ${GITHUB_SHA}`,
        `Prepared at: ${new Date().toISOString()}`,
        `Source run: https://github.com/${repository}/actions/runs/${GITHUB_RUN_ID}`,
        `Corresponding source: https://github.com/${repository}/archive/${GITHUB_SHA}.tar.gz`,
        `License: https://github.com/${repository}/blob/${GITHUB_SHA}/LICENSE`,
        '',
        'Downloads are replaced in place and can briefly be out of sync. Verify SHA256SUMS before use; retry if a file is missing or a checksum fails.',
      ].join('\n'),
    };
    const release = await api(`releases/tags/${tag}`, { optional: true });
    if (release?.immutable || (release && !release.prerelease)) {
      throw new Error('Refusing to replace an immutable or non-prerelease canary');
    }
    const ref = await api(`git/ref/tags/${tag}`, { optional: true });
    const main = await api('git/ref/heads/main');
    if (dryRun) {
      console.log(JSON.stringify({ wouldSkipStale: main.object.sha !== GITHUB_SHA,
        previousCommit: ref?.object.sha ?? null, commit: GITHUB_SHA, metadata,
        replaceAssets: expectedAssets, removeAssets: release ? (await listAssets(release.id))
          .filter(asset => !expectedAssets.includes(asset.name)).map(asset => asset.name) : [] }, null, 2));
      return;
    }
    if (main.object.sha !== GITHUB_SHA) {
      console.log(`Skipping canary for ${GITHUB_SHA}; main is now ${main.object.sha}`);
      return;
    }
    if (!ref) {
      await api('git/refs', { method: 'POST', body: { ref: `refs/tags/${tag}`, sha: GITHUB_SHA } });
    } else if (ref.object.sha !== GITHUB_SHA) {
      await api(`git/refs/tags/${tag}`, { method: 'PATCH', body: { sha: GITHUB_SHA, force: true } });
    }
    const current = release ?? await api('releases', { method: 'POST', body: metadata });
    const upload = (...names) => run(['gh', 'release', 'upload', tag, '--clobber', '--repo', repository,
      ...names.map(name => join(output, name))]);
    upload(bundleName, executorName);
    upload(checksumName);
    for (const asset of await listAssets(current.id)) {
      if (!expectedAssets.includes(asset.name)) await api(`releases/assets/${asset.id}`, { method: 'DELETE' });
    }
    const assets = await listAssets(current.id);
    if (assets.length !== expectedAssets.length
      || expectedAssets.some(name => !assets.some(asset => asset.name === name && asset.state === 'uploaded'))) {
      throw new Error('Canary release is missing an expected asset or still has extra assets');
    }
    await api(`releases/${current.id}`, { method: 'PATCH', body: metadata });
    console.log(`Published ${tag} for ${GITHUB_SHA}`);
  } finally {
    await rm(output, { recursive: true, force: true });
  }
}

if (import.meta.main) await releaseCanary(...process.argv.slice(2));
