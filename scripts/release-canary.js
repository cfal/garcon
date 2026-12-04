import { join } from 'node:path';
import { canaryArchives, checksumName, verifyCanaryAssets } from './canary-assets.js';

const repository = 'cfal/garcon';
const tag = 'canary';
const pendingHeading = '> **Canary update in progress or incomplete. Do not use the current assets.**';
const pendingNotice = [
  pendingHeading,
  '> Old or new archives may still be present until the next successful publish. The tag and notes may not match the downloads.',
].join('\n');

function run(args) {
  const result = Bun.spawnSync(args, { stdout: 'pipe', stderr: 'inherit' });
  if (result.exitCode !== 0) throw new Error(`${args[0]} ${args[1]} exited ${result.exitCode}`);
  return result.stdout.toString().trim();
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

async function findCanaryRelease() {
  const published = await api(`releases/tags/${tag}`, { optional: true });
  if (published) return published;
  // The tag lookup cannot find a draft left by an interrupted first publish.
  for (let page = 1; ; page++) {
    const batch = await api(`releases?per_page=100&page=${page}`);
    const draft = batch.find(release => release.draft && release.tag_name === tag);
    if (draft || batch.length < 100) return draft;
  }
}

async function releaseCanary(mode, directory, ...extra) {
  if (!['publish', 'dry-run'].includes(mode) || !directory || extra.length) {
    throw new Error('Usage: bun scripts/release-canary.js <publish|dry-run> <verified-asset-directory>');
  }
  const { GITHUB_REPOSITORY, GITHUB_EVENT_NAME, GITHUB_REF, GITHUB_SHA, GITHUB_RUN_ID, GH_TOKEN } = process.env;
  const dryRun = mode === 'dry-run';
  if (GITHUB_REPOSITORY !== repository || !GH_TOKEN || !/^[a-f0-9]{40}$/.test(GITHUB_SHA ?? '')
    || !/^\d+$/.test(GITHUB_RUN_ID ?? '')) throw new Error('Expected the canonical repository, a run, and its commit');
  if (!dryRun && (GITHUB_EVENT_NAME !== 'push' || GITHUB_REF !== 'refs/heads/main')) {
    throw new Error('Canary publication requires a push to main');
  }
  if (run(['git', 'rev-parse', 'HEAD']) !== GITHUB_SHA) throw new Error('Checkout does not match the build');

  const archives = canaryArchives(GITHUB_SHA);
  const expectedAssets = [...archives, checksumName];
  await verifyCanaryAssets(directory, archives);
  const metadata = {
    tag_name: tag,
    name: 'Garcon Canary',
    prerelease: true,
    make_latest: 'false',
  };
  const releaseBody = publishedAt => [
    'Unsigned, unstable build of main. Use a versioned release for stable installs.',
    '',
    `Commit: ${GITHUB_SHA}`,
    `Published at: ${publishedAt}`,
    `Source run: https://github.com/${repository}/actions/runs/${GITHUB_RUN_ID}`,
    `Corresponding source: https://github.com/${repository}/archive/${GITHUB_SHA}.tar.gz`,
    `License: https://github.com/${repository}/blob/${GITHUB_SHA}/LICENSE`,
    '',
    'All binaries are statically linked Linux x86-64 musl builds using mimalloc; performance may differ from glibc builds.',
    `- ${archives[0]}: server with in-process Local executor, CLI, and web app.`,
    `- ${archives[1]}: controller, CLI, and web app. No Local executor; connect a remote executor to run agents.`,
    `- ${archives[2]}: standalone executor and CLI for a remote executor host.`,
    '',
    'In a same-source loopback benchmark with four clients, musl with mimalloc vs glibc served the 1,000-chat list at 192 vs 336 requests/s (p99 27.94 vs 16.93 ms) and the newest 100 transcript rows at 1,818 vs 2,066 requests/s (p99 3.57 vs 2.96 ms). These are saturation measurements, not typical interactive latency.',
    'With four modeled browser tabs (eight reads/s total) and four paced streaming turns, musl with mimalloc vs glibc used 4.1% vs 2.5% of one core on the runtime thread. List p99 was 39.38 vs 25.24 ms, and page p99 5.91 vs 3.01 ms (80 reads per route).',
    '',
    'Download addresses change with the commit. Use SHA256SUMS to find the current archive names and verify downloaded files.',
    'During an update or after a failed publish, old archives may remain beside newer ones. SHA256SUMS is replaced after the new archives upload but before the old files are removed. The tag or notes can still refer to the previous commit. A retry of the same commit can replace files in place.',
    'Use this release only when no update warning is present and the Published at time is newer than all asset upload times.',
  ].join('\n');
  const release = await findCanaryRelease();
  if (release?.immutable || (release && !release.prerelease)) {
    throw new Error('Refusing to replace an immutable or non-prerelease canary');
  }
  const ref = await api(`git/ref/tags/${tag}`, { optional: true });
  if (ref && ref.object.sha !== GITHUB_SHA && canaryArchives(ref.object.sha)[0] === archives[0]) {
    throw new Error('Canary short hash collides with the current tag');
  }
  const main = await api('git/ref/heads/main');
  if (dryRun) {
    console.log(JSON.stringify({ wouldSkipStale: main.object.sha !== GITHUB_SHA,
      previousCommit: ref?.object.sha ?? null, commit: GITHUB_SHA,
      metadata: { ...metadata, body: releaseBody('<after asset uploads>') },
      replaceAssets: expectedAssets, removeAssets: release ? (await listAssets(release.id))
        .filter(asset => !expectedAssets.includes(asset.name)).map(asset => asset.name) : [] }, null, 2));
    return;
  }
  if (main.object.sha !== GITHUB_SHA) {
    console.log(`Skipping canary for ${GITHUB_SHA}; main is now ${main.object.sha}`);
    return;
  }
  let current = release;
  if (!current) {
    current = await api('releases', { method: 'POST', body: {
      ...metadata, body: pendingNotice, draft: true, target_commitish: GITHUB_SHA,
    } });
  } else if (!current.body?.startsWith(pendingHeading)) {
    await api(`releases/${current.id}`, { method: 'PATCH', body: {
      body: [pendingNotice, current.body].filter(Boolean).join('\n\n'), make_latest: 'false',
    } });
  }
  const upload = (...names) => run(['gh', 'release', 'upload', tag, '--clobber', '--repo', repository,
    ...names.map(name => join(directory, name))]);
  upload(...archives);
  upload(checksumName);
  const uploaded = await listAssets(current.id);
  if (expectedAssets.some(name => !uploaded.some(asset => asset.name === name && asset.state === 'uploaded'))) {
    throw new Error('Canary release is missing an expected asset before pruning');
  }
  for (const asset of uploaded) {
    if (!expectedAssets.includes(asset.name)) await api(`releases/assets/${asset.id}`, { method: 'DELETE' });
  }
  const assets = await listAssets(current.id);
  if (assets.length !== expectedAssets.length
    || expectedAssets.some(name => !assets.some(asset => asset.name === name && asset.state === 'uploaded'))) {
    throw new Error('Canary release is missing an expected asset or still has extra assets');
  }
  if (!ref) {
    await api('git/refs', { method: 'POST', body: { ref: `refs/tags/${tag}`, sha: GITHUB_SHA } });
  } else if (ref.object.sha !== GITHUB_SHA) {
    await api(`git/refs/tags/${tag}`, { method: 'PATCH', body: { sha: GITHUB_SHA, force: true } });
  }
  await api(`releases/${current.id}`, { method: 'PATCH', body: {
    ...metadata, draft: false, body: releaseBody(new Date().toISOString()),
  } });
  console.log(`Published ${tag} for ${GITHUB_SHA}`);
}

if (import.meta.main) await releaseCanary(...process.argv.slice(2));
