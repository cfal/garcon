import { appendFile, lstat } from 'node:fs/promises';
import { join } from 'node:path';
import { canaryArchives, checksumName, verifyCanaryAssets } from './canary-assets.js';
import { sha256File } from './rust-packaging.js';

const repository = 'cfal/garcon';
const tag = 'canary';
const mainRef = 'refs/heads/main';
const canaryModes = ['none', 'dry-run', 'publish'];
const metadata = { tag_name: tag, name: 'Canary', prerelease: true, make_latest: 'false' };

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
    // Uploads by release id: `gh release upload <tag>` may pick the published release while a draft shares its tag.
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

export async function isCanaryCurrent(github, commit) {
  const release = await github.request(`releases/tags/${tag}`, { optional: true });
  const ref = await github.request(`git/ref/tags/${tag}`, { optional: true });
  return release?.target_commitish === commit && ref?.object.sha === commit;
}

export async function decideCanary(github, { event, ref, repo, mode, commit }) {
  if (event === 'workflow_dispatch' && !canaryModes.includes(mode)) throw new Error(`Unknown canary mode: ${mode}`);
  const canonical = repo === repository;
  if (event !== 'schedule' && !(event === 'workflow_dispatch' && mode === 'publish')) {
    const check = canonical && (event === 'pull_request' || (event === 'workflow_dispatch' && mode === 'dry-run'));
    return { build: true, canary: check ? 'check' : 'none' };
  }
  if (event === 'schedule' && !canonical) return { build: false, canary: 'none' };
  if (!canonical || ref !== mainRef) throw new Error(`Canary publication requires ${repository} main`);
  if (!/^[a-f0-9]{40}$/.test(commit ?? '')) throw new Error('Expected the full commit being built');
  return await isCanaryCurrent(github, commit) ? { build: false, canary: 'none' } : { build: true, canary: 'publish' };
}

async function inspectCanary(github, commit) {
  const published = await github.request(`releases/tags/${tag}`, { optional: true });
  const ref = await github.request(`git/ref/tags/${tag}`, { optional: true });
  const previous = ref?.object.sha ?? null;
  const drafts = (await listAll(github, 'releases')).filter(release => release.draft && release.tag_name === tag);
  let refusal = null;
  if (published && (published.immutable || !published.prerelease)) {
    refusal = 'Refusing to replace an immutable or non-prerelease canary';
  } else if (previous && previous !== commit) {
    if (canaryArchives(previous)[0] === canaryArchives(commit)[0]) {
      refusal = 'Canary short hash collides with the current tag';
    } else {
      // Only a descendant may replace the canary, so a late rerun of an older build cannot move it backwards.
      const { status } = await github.request(`compare/${previous}...${commit}`);
      if (status !== 'ahead') refusal = `Refusing to move the canary from ${previous} to ${commit}: ${status}`;
    }
  }
  return { published, previous, drafts, refusal };
}

function releaseBody(commit, runId, publishedAt) {
  const archives = canaryArchives(commit);
  return [
    'Unsigned, unstable build of main, refreshed daily when main has new commits. Use a versioned release for stable installs.',
    '',
    `Commit: ${commit}`,
    `Published at: ${publishedAt}`,
    `Source run: https://github.com/${repository}/actions/runs/${runId}`,
    `Corresponding source: https://github.com/${repository}/archive/${commit}.tar.gz`,
    `License: https://github.com/${repository}/blob/${commit}/LICENSE`,
    '',
    'All binaries are statically linked Linux x86-64 musl builds using mimalloc; performance may differ from glibc builds.',
    `- ${archives[0]}: server with in-process Local executor, CLI, and web app.`,
    `- ${archives[1]}: controller, CLI, and web app. No Local executor; connect a remote executor to run agents.`,
    `- ${archives[2]}: standalone executor and CLI for a remote executor host.`,
    '',
    'In a same-source loopback benchmark with four clients, musl with mimalloc vs glibc served the 1,000-chat list at 192 vs 336 requests/s (p99 27.94 vs 16.93 ms) and the newest 100 transcript rows at 1,818 vs 2,066 requests/s (p99 3.57 vs 2.96 ms). These are saturation measurements, not typical interactive latency.',
    'With four modeled browser tabs (eight reads/s total) and four paced streaming turns, musl with mimalloc vs glibc used 4.1% vs 2.5% of one core on the runtime thread. List p99 was 39.38 vs 25.24 ms, and page p99 5.91 vs 3.01 ms (80 reads per route).',
    '',
    'Each publication replaces this release with a new one whose assets were uploaded and verified before it was published; a published canary never changes. Main may already have newer commits; the next daily canary includes them.',
    'Download addresses change with the commit. Use SHA256SUMS to find the current archive names and verify downloaded files.',
    'For a few seconds during a replacement no canary is published and downloads by tag fail; retry them.',
  ].join('\n');
}

export async function planCanary(github, { directory, commit, runId }) {
  const archives = canaryArchives(commit);
  await verifyCanaryAssets(directory, archives);
  const current = await isCanaryCurrent(github, commit);
  const { published, previous, drafts, refusal } = await inspectCanary(github, commit);
  return {
    wouldSkip: current, refusal, previousCommit: previous, commit,
    metadata: { ...metadata, target_commitish: commit, body: releaseBody(commit, runId, '<at publication>') },
    deleteDrafts: drafts.map(release => release.id), replaceRelease: published?.id ?? null,
    assets: [...archives, checksumName],
  };
}

async function verifyUploads(github, draft, directory, expected) {
  const assets = await listAll(github, `releases/${draft.id}/assets`);
  if (assets.length !== expected.length) throw new Error('Canary draft has missing or extra assets');
  for (const name of expected) {
    const asset = assets.find(candidate => candidate.name === name);
    const path = join(directory, name);
    if (asset?.state !== 'uploaded' || asset.size !== (await lstat(path)).size
      || (asset.digest && asset.digest !== `sha256:${await sha256File(path)}`)) {
      throw new Error(`Canary asset ${name} did not upload intact`);
    }
  }
}

export async function publishCanary(github, { directory, commit, runId, now = () => new Date() }) {
  const archives = canaryArchives(commit);
  const expected = [...archives, checksumName];
  await verifyCanaryAssets(directory, archives);
  const { published, previous, drafts, refusal } = await inspectCanary(github, commit);
  if (refusal) throw new Error(refusal);
  for (const leftover of drafts) await github.request(`releases/${leftover.id}`, { method: 'DELETE' });
  const draft = await github.request('releases', { method: 'POST', body: {
    ...metadata, draft: true, target_commitish: commit,
  } });
  for (const name of expected) await github.upload(draft, name, join(directory, name));
  await verifyUploads(github, draft, directory, expected);
  // The window without a published canary runs from this deletion to the publication below.
  if (published) await github.request(`releases/${published.id}`, { method: 'DELETE' });
  // The tag moves before publication because publishing ignores target_commitish once the tag exists.
  if (!previous) {
    await github.request('git/refs', { method: 'POST', body: { ref: `refs/tags/${tag}`, sha: commit } });
  } else if (previous !== commit) {
    await github.request(`git/refs/tags/${tag}`, { method: 'PATCH', body: { sha: commit, force: true } });
  }
  const release = await github.request(`releases/${draft.id}`, { method: 'PATCH', body: {
    ...metadata, draft: false, body: releaseBody(commit, runId, now().toISOString()),
  } });
  if (release.draft || release.tag_name !== tag) throw new Error('Canary draft was not published');
  console.log(`Published ${tag} for ${commit}`);
}

async function main(mode, directory, ...extra) {
  const { GITHUB_REPOSITORY, GITHUB_EVENT_NAME, GITHUB_REF, GITHUB_SHA, GITHUB_RUN_ID, GITHUB_OUTPUT, GH_TOKEN } = process.env;
  const usage = 'Usage: bun scripts/release-canary.js gate | <publish|dry-run> <verified-asset-directory>';
  if (!GH_TOKEN) throw new Error('Expected GH_TOKEN');
  const github = githubClient(GH_TOKEN);
  if (mode === 'gate') {
    if (directory !== undefined || !GITHUB_OUTPUT) throw new Error(usage);
    const decision = await decideCanary(github, { event: GITHUB_EVENT_NAME, ref: GITHUB_REF,
      repo: GITHUB_REPOSITORY, mode: process.env.CANARY_MODE, commit: GITHUB_SHA });
    await appendFile(GITHUB_OUTPUT, `build=${decision.build}\ncanary=${decision.canary}\n`);
    console.log(`Canary decision for ${GITHUB_EVENT_NAME} at ${GITHUB_SHA}: ${JSON.stringify(decision)}`);
    return;
  }
  if (!['publish', 'dry-run'].includes(mode) || !directory || extra.length) throw new Error(usage);
  if (GITHUB_REPOSITORY !== repository || !/^[a-f0-9]{40}$/.test(GITHUB_SHA ?? '')
    || !/^\d+$/.test(GITHUB_RUN_ID ?? '')) throw new Error('Expected the canonical repository, a run, and its commit');
  if (mode === 'publish' && (!['schedule', 'workflow_dispatch'].includes(GITHUB_EVENT_NAME) || GITHUB_REF !== mainRef)) {
    throw new Error('Canary publication requires a scheduled or dispatched run on main');
  }
  if (run(['git', 'rev-parse', 'HEAD']) !== GITHUB_SHA) throw new Error('Checkout does not match the build');
  const options = { directory, commit: GITHUB_SHA, runId: GITHUB_RUN_ID };
  if (mode === 'dry-run') console.log(JSON.stringify(await planCanary(github, options), null, 2));
  else await publishCanary(github, options);
}

if (import.meta.main) await main(...process.argv.slice(2));
