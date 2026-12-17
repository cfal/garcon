import { lstat } from 'node:fs/promises';
import { join } from 'node:path';
import { canaryArchives, checksumName, verifyCanaryAssets } from './canary-assets.js';
import { sha256File } from './rust-packaging.js';

const repository = 'cfal/garcon';
const mainRef = 'refs/heads/main';
const tag = 'canary';

function run(args) {
  const result = Bun.spawnSync(args, { stdout: 'pipe', stderr: 'inherit' });
  if (result.exitCode !== 0) throw new Error(`${args[0]} ${args[1]} exited ${result.exitCode}`);
  return result.stdout.toString().trim();
}

export function githubClient(token) {
  const headers = {
    Accept: 'application/vnd.github+json',
    Authorization: `Bearer ${token}`,
    'X-GitHub-Api-Version': '2022-11-28',
  };
  async function reply(response, label) {
    if (!response.ok) throw new Error(`GitHub ${label}: HTTP ${response.status}: ${await response.text()}`);
    return response.status === 204 ? null : response.json();
  }
  return {
    async request(path, { method = 'GET', body, optional = false } = {}) {
      const response = await fetch(`https://api.github.com/repos/${repository}/${path}`, {
        method,
        headers: { ...headers, 'Content-Type': 'application/json' },
        body: body === undefined ? undefined : JSON.stringify(body),
      });
      if (optional && response.status === 404) return null;
      return reply(response, `${method} ${path}`);
    },
    async upload(release, name, path) {
      const url = `https://uploads.github.com/repos/${repository}/releases/${release.id}/assets?name=${encodeURIComponent(name)}`;
      return reply(await fetch(url, {
        method: 'POST',
        headers: { ...headers, 'Content-Type': 'application/octet-stream' },
        body: Bun.file(path),
      }), `upload ${name}`);
    },
  };
}

async function listAll(github, path) {
  const items = [];
  for (let page = 1; ; page++) {
    const batch = await github.request(`${path}?per_page=100&page=${page}`);
    items.push(...batch);
    if (batch.length < 100) return items;
  }
}

async function inspectRelease(github, commit) {
  const published = await github.request(`releases/tags/${tag}`, { optional: true });
  const ref = await github.request(`git/ref/tags/${tag}`, { optional: true });
  const previous = ref?.object.sha ?? null;
  const drafts = (await listAll(github, 'releases')).filter(release => release.draft && release.tag_name === tag);
  let refusal = null;
  if (!published || ref?.object.type !== 'commit' || drafts.length) {
    refusal = 'Expected one published Canary with a lightweight tag and no drafts';
  } else if (published.immutable || !published.prerelease) {
    refusal = `Refusing to replace an immutable or non-prerelease ${tag}`;
  } else if (previous !== commit) {
    if (canaryArchives(previous)[0] === canaryArchives(commit)[0]) {
      refusal = `Short hash collides with the current ${tag} tag`;
    } else {
      const { status } = await github.request(`compare/${previous}...${commit}`);
      if (status !== 'ahead') refusal = `Refusing to move ${tag} from ${previous} to ${commit}: ${status}`;
    }
  }
  return { published, previous, refusal };
}

function releaseBody(commit, runId, publishedAt) {
  const archives = canaryArchives(commit);
  return [
    'Unstable build from a push to main that passed Linux and macOS distribution checks. Use a versioned release for stable installs.',
    '',
    `Commit: ${commit}`,
    `Published at: ${publishedAt}`,
    `Source run: https://github.com/${repository}/actions/runs/${runId}`,
    `Corresponding source: https://github.com/${repository}/archive/${commit}.tar.gz`,
    `License: https://github.com/${repository}/blob/${commit}/LICENSE`,
    '',
    'Static Linux x86-64 builds. Prefer glibc on glibc hosts. Choose musl on Alpine or for a self-contained resolver.',
    'macOS arm64 server builds use system libraries. Install with install.sh canary. No Developer ID signing or notarization.',
    'The full bundle includes the controller, managed Local executor, CLI and web app. The remote executor archive includes the executor and CLI. The controller and executor each run script evaluation in a fresh child process with its own memory limit.',
    ...archives.map(name => `- ${name}`),
    '',
    'Download addresses change with the commit. Use SHA256SUMS to find the current archive names and verify downloaded files.',
    'Downloads by tag can fail briefly during the checksum switch. Retry them after a few seconds.',
  ].join('\n');
}

function metadata(commit, runId, publishedAt) {
  return {
    name: `Canary (${publishedAt.slice(0, 10)}) at ${commit.slice(0, 8)}`,
    target_commitish: commit, prerelease: true, make_latest: 'false',
    body: releaseBody(commit, runId, publishedAt),
  };
}

export async function planCanary(github, { directory, commit, runId, now = () => new Date() }) {
  const archives = canaryArchives(commit);
  await verifyCanaryAssets(directory, archives);
  const { published, previous, refusal } = await inspectRelease(github, commit);
  return {
    refusal, previousCommit: previous, commit, releaseId: published?.id,
    metadata: metadata(commit, runId, now().toISOString()), assets: [...archives, checksumName],
  };
}

function ownedAsset(name) {
  return /^garcon(?:-executor)?-linux_x86_64-[a-f0-9]{8}-(?:glibc|musl)\.tar\.gz$/.test(name)
    || /^garcon(?:-executor)?-v\d+\.\d+\.\d+-[a-f0-9]{8}-(?:linux-x86_64-(?:glibc|musl)|darwin-arm64)\.tar\.gz$/.test(name)
    || /^SHA256SUMS(?:-[a-f0-9]{40})?$/.test(name);
}

async function matches(asset, file) {
  return asset?.state === 'uploaded' && asset.size === (await lstat(file)).size
    && asset.digest === `sha256:${await sha256File(file)}`;
}

export async function publishCanary(github, options) {
  const { directory, commit, runId, now = () => new Date() } = options;
  const { refusal, previousCommit, releaseId, assets } = await planCanary(github, options);
  if (refusal) throw new Error(refusal);
  const list = () => listAll(github, `releases/${releaseId}/assets`);
  const existing = await list();
  if (existing.some(asset => !ownedAsset(asset.name))) throw new Error('Unexpected Canary asset');
  const current = existing.find(asset => asset.name === checksumName);
  const switching = !await matches(current, join(directory, checksumName));
  const stagedName = `SHA256SUMS-${commit}`;
  const uploadAs = name => switching && name === checksumName ? stagedName : name;
  for (const name of assets) {
    const uploadName = uploadAs(name);
    const prior = existing.find(asset => asset.name === uploadName);
    const file = join(directory, name);
    if (prior?.state === 'starter') {
      await github.request(`releases/assets/${prior.id}`, { method: 'DELETE' });
    } else if (prior) {
      if (!await matches(prior, file)) throw new Error(`Conflicting Canary asset ${uploadName}`);
      continue;
    }
    await github.upload({ id: releaseId }, uploadName, file);
  }

  const uploaded = await list();
  const expectedNames = new Set(existing.map(asset => asset.name));
  for (const name of assets) expectedNames.add(uploadAs(name));
  if (uploaded.length !== expectedNames.size || uploaded.some(asset => !expectedNames.has(asset.name))) {
    throw new Error('Canary uploads did not match the expected inventory');
  }
  for (const name of assets) {
    const uploadName = uploadAs(name);
    const asset = uploaded.find(item => item.name === uploadName);
    if (!await matches(asset, join(directory, name))) throw new Error(`Canary asset ${name} did not upload intact`);
  }
  const live = await inspectRelease(github, commit);
  if (live.refusal || live.published.id !== releaseId || live.previous !== previousCommit) {
    throw new Error('Canary changed during upload');
  }
  if (previousCommit !== commit) {
    await github.request(`git/refs/tags/${tag}`, { method: 'PATCH', body: { sha: commit, force: false } });
  }
  if (switching) {
    const staged = uploaded.find(asset => asset.name === stagedName);
    if (current) await github.request(`releases/assets/${current.id}`, { method: 'DELETE' });
    await github.request(`releases/assets/${staged.id}`, { method: 'PATCH', body: { name: checksumName } });
  }
  if (switching || !live.published.body?.includes(`Commit: ${commit}\n`)) {
    const body = metadata(commit, runId, now().toISOString());
    const release = await github.request(`releases/${releaseId}`, { method: 'PATCH', body });
    if (release.draft || !release.prerelease || release.tag_name !== tag || release.name !== body.name) {
      throw new Error('Canary metadata update failed');
    }
  }
  for (const asset of existing) {
    if (!assets.includes(asset.name) && !(switching && asset.name === stagedName)) {
      await github.request(`releases/assets/${asset.id}`, { method: 'DELETE' });
    }
  }
  const final = await list();
  if (final.length !== assets.length) throw new Error('Unexpected final Canary inventory');
  for (const name of assets) {
    if (!await matches(final.find(asset => asset.name === name), join(directory, name))) {
      throw new Error(`Invalid published Canary asset ${name}`);
    }
  }
  console.log(`Verified Canary ${releaseId} for ${commit}`);
}

async function main(mode, directory, ...extra) {
  const { GITHUB_REPOSITORY, GITHUB_EVENT_NAME, GITHUB_REF, GITHUB_SHA, GITHUB_RUN_ID, GH_TOKEN } = process.env;
  if (!['publish', 'dry-run'].includes(mode) || !directory || extra.length || !GH_TOKEN) {
    throw new Error('Usage: bun scripts/release-canary.js <publish|dry-run> <verified-asset-directory> with GH_TOKEN');
  }
  if (GITHUB_REPOSITORY !== repository || !/^[a-f0-9]{40}$/.test(GITHUB_SHA ?? '')
    || !/^\d+$/.test(GITHUB_RUN_ID ?? '')) throw new Error('Expected the canonical repository, a run, and its commit');
  if (mode === 'publish' && (GITHUB_EVENT_NAME !== 'push' || GITHUB_REF !== mainRef)) {
    throw new Error('Canary publication requires a push to main');
  }
  if (run(['git', 'rev-parse', 'HEAD']) !== GITHUB_SHA) throw new Error('Checkout does not match the build');
  const github = githubClient(GH_TOKEN);
  const options = { directory, commit: GITHUB_SHA, runId: GITHUB_RUN_ID };
  if (mode === 'dry-run') console.log(JSON.stringify(await planCanary(github, options), null, 2));
  else await publishCanary(github, options);
}

if (import.meta.main) await main(...process.argv.slice(2));
