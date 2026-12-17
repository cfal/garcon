import { afterAll, beforeAll, expect, test } from 'bun:test';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { canaryArchives, canaryChecksums, checksumName } from '../canary-assets.js';
import { planCanary, publishCanary } from '../release-canary.js';

const [FIRST, OLD, NEW, NEWER] = ['1', '2', '3', '4'].map(digit => digit.repeat(40));
const history = [FIRST, OLD, NEW, NEWER];
const PUBLISHED_AT = new Date('2026-12-05T06:19:03.000Z');
const directories = {};

beforeAll(async () => {
  for (const commit of [NEW, NEWER]) {
    const directory = await mkdtemp(join(tmpdir(), 'release-canary-'));
    const archives = canaryArchives(commit);
    for (const [index, name] of archives.entries()) await writeFile(join(directory, name), `synthetic ${index} ${commit}`);
    await writeFile(join(directory, checksumName), await canaryChecksums(directory, archives));
    directories[commit] = directory;
  }
});

afterAll(async () => {
  for (const directory of Object.values(directories)) await rm(directory, { recursive: true, force: true });
});

const expectedAssets = commit => [...canaryArchives(commit), checksumName].sort();

function completeRelease(id, commit, extra = {}) {
  return {
    id, tag_name: 'canary', name: 'Canary', draft: false, prerelease: true, immutable: false,
    target_commitish: commit, body: `Commit: ${commit}`, published_at: '2026-12-04T06:17:00Z',
    assets: expectedAssets(commit).map((name, index) => ({
      id: id * 10 + index, name, state: 'uploaded', size: 1, digest: null,
    })),
    ...extra,
  };
}

function fakeGitHub({ releases = [], tag = null } = {}) {
  const channel = 'canary';
  const world = { releases: structuredClone(releases), tag, nextId: 100, mutations: [], views: [], interruptAfter: null };
  const published = () => world.releases.find(release => !release.draft && release.tag_name === channel) ?? null;
  const byId = id => world.releases.find(release => release.id === Number(id));
  const page = (items, number) => structuredClone(items.slice((number - 1) * 100, number * 100));
  const view = () => {
    const release = published();
    return { tag: world.tag, release: release && {
      id: release.id, name: release.name, prerelease: release.prerelease, target: release.target_commitish,
      body: release.body, assets: release.assets.map(asset => `${asset.name}:${asset.state}`).sort(),
    } };
  };
  world.view = view;
  const mutated = (label, result) => {
    world.mutations.push(label);
    world.views.push(view());
    if (world.interruptAfter === label) throw new Error(`interrupted after ${label}`);
    return structuredClone(result);
  };
  const compare = (base, head) => {
    const [from, to] = [history.indexOf(base), history.indexOf(head)];
    if (from < 0 || to < 0) return 'diverged';
    return to > from ? 'ahead' : to < from ? 'behind' : 'identical';
  };
  const github = {
    async request(path, { method = 'GET', body, optional = false } = {}) {
      const missing = () => {
        if (optional) return null;
        throw new Error(`HTTP 404 ${method} ${path}`);
      };
      let match;
      if (method === 'GET') {
        if (path === `releases/tags/${channel}`) return structuredClone(published()) ?? missing();
        if (path === `git/ref/tags/${channel}`) {
          return world.tag ? { ref: `refs/tags/${channel}`, object: { type: 'commit', sha: world.tag } } : missing();
        }
        if ((match = /^releases\?per_page=100&page=(\d+)$/.exec(path))) return page(world.releases, match[1]);
        if ((match = /^releases\/(\d+)\/assets\?per_page=100&page=(\d+)$/.exec(path))) {
          return page(byId(match[1]).assets, match[2]);
        }
        if ((match = /^compare\/([a-f0-9]{40})\.\.\.([a-f0-9]{40})$/.exec(path))) {
          return { status: compare(match[1], match[2]) };
        }
      }
      if ((match = /^releases\/assets\/(\d+)$/.exec(path))) {
        const assets = published().assets;
        const index = assets.findIndex(asset => asset.id === Number(match[1]));
        if (index < 0) return missing();
        const asset = assets[index];
        const label = `${method} ${asset.name}`;
        if (method === 'DELETE') assets.splice(index, 1);
        else if (method === 'PATCH' && !assets.some(item => item.name === body.name)) Object.assign(asset, body);
        else throw new Error('Unexpected asset mutation');
        return mutated(label, asset);
      }
      if ((match = /^releases\/(\d+)$/.exec(path)) && method === 'PATCH') {
        return mutated(`${method} ${path}`, Object.assign(byId(match[1]), body));
      }
      if (method === 'PATCH' && path === `git/refs/tags/${channel}` && world.tag && body.force === false) {
        world.tag = body.sha;
        return mutated(`${method} ${path}`, { object: { sha: body.sha } });
      }
      throw new Error(`Unexpected API request: ${method} ${path}`);
    },
    async upload(release, name, file) {
      const target = byId(release.id);
      if (!target || target.draft || target.assets.some(asset => asset.name === name)) throw new Error(`HTTP 422 upload ${name}`);
      const bytes = await readFile(file);
      const asset = { id: world.nextId++, name, state: 'uploaded', size: bytes.length,
        digest: `sha256:${new Bun.CryptoHasher('sha256').update(bytes).digest('hex')}` };
      target.assets.push(asset);
      world.tamper?.(target.assets, asset);
      return mutated(`upload ${name}`, asset);
    },
  };
  return { world, github };
}

const options = commit => ({ directory: directories[commit], commit, runId: '123', now: () => PUBLISHED_AT });
const publish = (github, commit) => publishCanary(github, options(commit));

function expectComplete(world, commit) {
  expect(world.releases).toHaveLength(1);
  const [release] = world.releases;
  expect(release).toMatchObject({
    id: 1, tag_name: 'canary', name: `Canary (2026-12-05) at ${commit.slice(0, 8)}`,
    draft: false, prerelease: true, make_latest: 'false', target_commitish: commit,
    published_at: '2026-12-04T06:17:00Z',
  });
  expect(release.assets.map(asset => asset.name).sort()).toEqual(expectedAssets(commit));
  expect(release.assets.every(asset => asset.state === 'uploaded')).toBe(true);
  expect(world.tag).toBe(commit);
  expect(release.body).toContain(`Commit: ${commit}\nPublished at: ${PUBLISHED_AT.toISOString()}\n`);
}

test.each([
  ['workflow_dispatch', 'refs/heads/main', 'cfal/garcon', 'requires a push to main'],
  ['schedule', 'refs/heads/main', 'cfal/garcon', 'requires a push to main'],
  ['push', 'refs/heads/topic', 'cfal/garcon', 'requires a push to main'],
  ['push', 'refs/heads/main', 'fork/garcon', 'Expected the canonical repository'],
])('publish rejects %s on %s in %s before opening artifacts', (event, ref, repo, error) => {
  const result = Bun.spawnSync([process.execPath, join(import.meta.dir, '../release-canary.js'), 'publish', 'absent'], {
    env: { GITHUB_REPOSITORY: repo, GITHUB_EVENT_NAME: event, GITHUB_REF: ref,
      GITHUB_SHA: NEW, GITHUB_RUN_ID: '123', GH_TOKEN: 'unused' },
  });
  expect(result.exitCode).not.toBe(0);
  expect(result.stderr.toString()).toContain(error);
});

test('the first update replaces legacy filenames in place and reruns are idempotent', async () => {
  const release = completeRelease(1, OLD);
  release.assets = release.assets.filter(asset => !asset.name.includes('-darwin-'));
  for (const asset of release.assets) {
    asset.name = asset.name.replace(/-v[\d.]+-22222222-linux-x86_64/, '-linux_x86_64-22222222');
  }
  const { world, github } = fakeGitHub({ releases: [release], tag: OLD });
  const plan = await planCanary(github, options(NEW));
  expect(plan).toMatchObject({ refusal: null, previousCommit: OLD, commit: NEW, releaseId: 1,
    assets: [...canaryArchives(NEW), checksumName] });
  expect(world.mutations).toEqual([]);
  await publish(github, NEW);
  expectComplete(world, NEW);
  expect(world.views.every(view => view.release?.id === 1)).toBe(true);
  expect(world.mutations).toEqual([
    ...canaryArchives(NEW).map(name => `upload ${name}`), `upload SHA256SUMS-${NEW}`,
    'PATCH git/refs/tags/canary', 'DELETE SHA256SUMS', `PATCH SHA256SUMS-${NEW}`, 'PATCH releases/1',
    ...release.assets.filter(asset => asset.name !== checksumName).map(asset => `DELETE ${asset.name}`),
  ]);
  world.mutations = [];
  await publish(github, NEW);
  expect(world.mutations).toEqual([]);
  await publish(github, NEWER);
  expectComplete(world, NEWER);
});

test.each([
  `upload ${canaryArchives(NEW)[0]}`, `upload SHA256SUMS-${NEW}`, 'PATCH git/refs/tags/canary',
  'DELETE SHA256SUMS', `PATCH SHA256SUMS-${NEW}`, 'PATCH releases/1', `DELETE ${canaryArchives(OLD)[0]}`,
])('interruption after %s recovers on retry or the next push', async label => {
  for (const next of [NEW, NEWER]) {
    const { world, github } = fakeGitHub({ releases: [completeRelease(1, OLD)], tag: OLD });
    world.interruptAfter = label;
    await expect(publish(github, NEW)).rejects.toThrow(`interrupted after ${label}`);
    expect(world.view().release.id).toBe(1);
    world.interruptAfter = null;
    await publish(github, next);
    expectComplete(world, next);
  }
});

test.each([
  ['incorrect size', (_assets, asset) => { asset.size += 1; }],
  ['incorrect digest', (_assets, asset) => { asset.digest = `sha256:${'0'.repeat(64)}`; }],
  ['missing digest', (_assets, asset) => { asset.digest = null; }],
  ['incomplete upload', (_assets, asset) => { asset.state = 'starter'; }],
  ['missing asset', assets => { assets.pop(); }],
  ['extra asset', assets => { assets.push({ name: 'unexpected' }); }],
  ['substitution', (_assets, asset) => { asset.name = 'garcon-extra.tar.gz'; }],
])('%s leaves the old checksums, downloads and tag intact', async (_case, tamper) => {
  const before = completeRelease(1, OLD);
  const { world, github } = fakeGitHub({ releases: [before], tag: OLD });
  world.tamper = (assets, asset) => { if (asset.name.startsWith(checksumName)) tamper(assets, asset); };
  await expect(publish(github, NEW)).rejects.toThrow(/did not upload intact|did not match the expected inventory/);
  expect(world.tag).toBe(OLD);
  expect(world.releases[0].assets.slice(0, before.assets.length)).toEqual(before.assets);
  expect(world.mutations.every(item => item.startsWith('upload '))).toBe(true);
});

test('an interrupted upload can be retried without touching the active assets', async () => {
  const { world, github } = fakeGitHub({ releases: [completeRelease(1, OLD)], tag: OLD });
  world.tamper = (_assets, asset) => { asset.state = 'starter'; };
  await expect(publish(github, NEW)).rejects.toThrow('did not upload intact');
  world.tamper = null;
  await publish(github, NEW);
  expectComplete(world, NEW);
});

test('a concurrent tag change interrupts publication before promotion', async () => {
  const { world, github } = fakeGitHub({ releases: [completeRelease(1, OLD)], tag: OLD });
  world.tamper = () => { world.tag = NEWER; };
  await expect(publish(github, NEW)).rejects.toThrow('changed during upload');
  expect(world.mutations.every(item => item.startsWith('upload '))).toBe(true);
});

test.each([
  ['missing release', {}, 'Expected one published'],
  ['existing draft', { releases: [completeRelease(1, OLD), completeRelease(2, NEW, { draft: true })], tag: OLD }, 'no drafts'],
  ['immutable release', { releases: [completeRelease(1, OLD, { immutable: true })], tag: OLD }, 'immutable'],
  ['stable release', { releases: [completeRelease(1, OLD, { prerelease: false })], tag: OLD }, 'non-prerelease'],
  ['older build', { releases: [completeRelease(1, NEWER)], tag: NEWER }, 'behind'],
  ['diverged build', { releases: [completeRelease(1, OLD)], tag: 'f'.repeat(40) }, 'diverged'],
  ['short hash collision', { releases: [completeRelease(1, OLD)], tag: `${NEW.slice(0, 8)}${'5'.repeat(32)}` }, 'collides'],
  ['unknown asset', { releases: [completeRelease(1, OLD, { assets: [{ name: 'unrelated' }] })], tag: OLD }, 'Unexpected'],
])('publication refuses %s before any mutation', async (_case, initial, message) => {
  const { world, github } = fakeGitHub(initial);
  await expect(publish(github, NEW)).rejects.toThrow(message);
  expect(world.mutations).toEqual([]);
});
