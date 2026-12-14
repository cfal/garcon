import { afterAll, beforeAll, expect, test } from 'bun:test';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { canaryArchives, canaryChecksums, checksumName } from '../canary-assets.js';
import { decideCanary, planCanary, publishRolling } from '../release-canary.js';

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

function fakeGitHub({ releases = [], tag = null, now = PUBLISHED_AT, channel = 'canary' } = {}) {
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
      if (method === 'POST' && path === 'releases' && body.draft === true) {
        const release = { ...body, id: world.nextId++, immutable: false, published_at: null, assets: [] };
        world.releases.push(release);
        return mutated(`${method} ${path}`, release);
      }
      if ((match = /^releases\/(\d+)$/.exec(path)) && byId(match[1])) {
        const release = byId(match[1]);
        if (method === 'DELETE') {
          world.releases.splice(world.releases.indexOf(release), 1);
          return mutated(`${method} ${path}`, null);
        }
        if (method === 'PATCH') {
          if (release.draft && body.draft === false) {
            if (published()) throw new Error('HTTP 422 tag_name already_exists');
            world.tag ??= release.target_commitish;
            release.published_at = now.toISOString();
          }
          Object.assign(release, body);
          return mutated(`${method} ${path}`, release);
        }
      }
      if (method === 'POST' && path === 'git/refs' && !world.tag && body.ref === `refs/tags/${channel}`) {
        world.tag = body.sha;
        return mutated(`${method} ${path}`, { object: { sha: body.sha } });
      }
      if (method === 'PATCH' && path === `git/refs/tags/${channel}` && world.tag && body.force === true) {
        world.tag = body.sha;
        return mutated(`${method} ${path}`, { object: { sha: body.sha } });
      }
      throw new Error(`Unexpected API request: ${method} ${path}`);
    },
    async upload(release, name, file) {
      const target = byId(release.id);
      if (!target?.draft || target.assets.some(asset => asset.name === name)) throw new Error(`HTTP 422 upload ${name}`);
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

const publish = (github, commit, mode = 'publish') => publishRolling(github, {
  directory: directories[commit], commit, mode, runId: '123', now: () => PUBLISHED_AT,
});
const schedule = (github, commit) => decideCanary(github, {
  event: 'schedule', ref: 'refs/heads/main', repo: 'cfal/garcon', mode: '', commit,
});

function expectComplete(world, commit) {
  expect(world.releases).toHaveLength(1);
  const [release] = world.releases;
  expect(release).toMatchObject({
    tag_name: 'canary', name: 'Canary', draft: false, prerelease: true, make_latest: 'false',
    target_commitish: commit, published_at: PUBLISHED_AT.toISOString(),
  });
  expect(release.assets.map(asset => asset.name).sort()).toEqual(expectedAssets(commit));
  expect(release.assets.every(asset => asset.state === 'uploaded')).toBe(true);
  expect(world.tag).toBe(commit);
  expect(release.body).toContain(`Commit: ${commit}\nPublished at: ${PUBLISHED_AT.toISOString()}\n`);
}

function expectNothingHalfPublished(world, before, commit) {
  for (const view of world.views) {
    if (view.release === null || Bun.deepEquals(view, before)) continue;
    expect(view.tag).toBe(commit);
    expect(view.release).toMatchObject({ name: 'Canary', prerelease: true, target: commit });
    expect(view.release.assets).toEqual(expectedAssets(commit).map(name => `${name}:uploaded`));
  }
}

const replacement = [
  'POST releases',
  ...[...canaryArchives(NEW), checksumName].map(name => `upload ${name}`),
  'DELETE releases/1',
  'PATCH git/refs/tags/canary',
  'PATCH releases/100',
];

test('main builds advance independently, preserve canary drafts and ignore duplicate runs', async () => {
  const untouched = [completeRelease(1, FIRST), completeRelease(2, OLD, { draft: true })];
  const { world, github } = fakeGitHub({ channel: 'main-build', releases: untouched });
  await publish(github, NEW, 'publish-main');
  await publish(github, NEWER, 'publish-main');
  expect(world.releases.slice(0, 2)).toEqual(untouched);
  expect(world.releases).toHaveLength(3);
  expect(world.tag).toBe(NEWER);
  expect(world.releases[2]).toMatchObject({
    tag_name: 'main-build', name: 'Main build', target_commitish: NEWER, draft: false, prerelease: true, make_latest: 'false',
  });
  expect(world.releases[2].assets.map(asset => asset.name).sort()).toEqual(expectedAssets(NEWER));
  world.mutations = [];
  await publish(github, NEWER, 'publish-main');
  await expect(publish(github, NEW, 'publish-main')).rejects.toThrow('behind');
  expect(world.mutations).toEqual([]);
});

test.each([
  ['workflow_dispatch', 'refs/heads/main', 'cfal/garcon', 'requires a push to main'],
  ['schedule', 'refs/heads/main', 'cfal/garcon', 'requires a push to main'],
  ['push', 'refs/heads/topic', 'cfal/garcon', 'requires a push to main'],
  ['push', 'refs/heads/main', 'fork/garcon', 'Expected the canonical repository'],
])('publish-main rejects %s on %s in %s before opening artifacts', (event, ref, repo, error) => {
  const result = Bun.spawnSync([process.execPath, join(import.meta.dir, '../release-canary.js'), 'publish-main', 'absent'], {
    env: { GITHUB_REPOSITORY: repo, GITHUB_EVENT_NAME: event, GITHUB_REF: ref,
      GITHUB_SHA: NEW, GITHUB_RUN_ID: '123', GH_TOKEN: 'unused' },
  });
  expect(result.exitCode).not.toBe(0);
  expect(result.stderr.toString()).toContain(error);
});

test('replacement uploads to a fresh draft and leaves no published canary only from deletion to publication', async () => {
  const { world, github } = fakeGitHub({ releases: [completeRelease(1, OLD)], tag: OLD });
  const before = world.view();
  await publish(github, NEW);
  expect(world.mutations).toEqual(replacement);
  const deletion = world.mutations.indexOf('DELETE releases/1');
  expect(world.views.slice(0, deletion).every(view => Bun.deepEquals(view, before))).toBe(true);
  expect(world.views.slice(deletion, -1).map(view => view.release)).toEqual([null, null]);
  expect(world.views.at(-2).tag).toBe(NEW);
  expectNothingHalfPublished(world, before, NEW);
  expectComplete(world, NEW);
  expect(await schedule(github, NEW)).toEqual({ build: false, canary: 'none' });
});

test('a first publication creates the tag and a scheduled run skips once it is current', async () => {
  const { world, github } = fakeGitHub();
  expect(await schedule(github, NEW)).toEqual({ build: true, canary: 'publish' });
  await publish(github, NEW);
  expect(world.mutations).toEqual([...replacement.slice(0, canaryArchives(NEW).length + 2), 'POST git/refs', 'PATCH releases/100']);
  expect(world.views.slice(0, -1).every(view => view.release === null)).toBe(true);
  expectComplete(world, NEW);
  expect(await schedule(github, NEW)).toEqual({ build: false, canary: 'none' });
});

test('leftover drafts are deleted before the new draft, leaving exactly one canary', async () => {
  const drafts = [{ ...completeRelease(7, OLD), draft: true }, { ...completeRelease(8, NEW), draft: true, assets: [] }];
  const { world, github } = fakeGitHub({ releases: [completeRelease(1, OLD), ...drafts], tag: OLD });
  await publish(github, NEW);
  expect(world.mutations).toEqual(['DELETE releases/7', 'DELETE releases/8', ...replacement]);
  expectComplete(world, NEW);
});

test.each([
  ['the draft exists', 'POST releases', true],
  ['the assets are uploaded', `upload ${checksumName}`, true],
  ['the old release is deleted', 'DELETE releases/1', false],
  ['the tag is moved', 'PATCH git/refs/tags/canary', false],
])('a run interrupted after %s recovers on a rerun and on the next day', async (_case, label, previousVisible) => {
  for (const next of [NEW, NEWER]) {
    const { world, github } = fakeGitHub({ releases: [completeRelease(1, OLD)], tag: OLD });
    const before = world.view();
    world.interruptAfter = label;
    await expect(publish(github, NEW)).rejects.toThrow(`interrupted after ${label}`);
    expect(world.view().release).toEqual(previousVisible ? before.release : null);
    expectNothingHalfPublished(world, before, NEW);
    expect(world.releases.filter(release => release.draft)).toHaveLength(1);
    expect(await schedule(github, next)).toEqual({ build: true, canary: 'publish' });
    world.interruptAfter = null;
    const resumed = world.view();
    world.views = [];
    await publish(github, next);
    expectNothingHalfPublished(world, resumed, next);
    expectComplete(world, next);
  }
});

test.each([
  ['a size that differs', (_assets, asset) => { asset.size += 1; }],
  ['a digest that differs', (_assets, asset) => { asset.digest = `sha256:${'0'.repeat(64)}`; }],
  ['an incomplete upload', (_assets, asset) => { asset.state = 'starter'; }],
  ['a missing asset', assets => { assets.pop(); }],
  ['an extra asset', assets => { assets.push({ ...assets.at(-1), id: 999, name: 'garcon-extra.tar.gz' }); }],
  ['a substituted asset', assets => { assets.at(-1).name = 'garcon-extra.tar.gz'; }],
])('an upload with %s stops before the old canary is touched', async (_case, tamper) => {
  const { world, github } = fakeGitHub({ releases: [completeRelease(1, OLD)], tag: OLD });
  const before = world.view();
  world.tamper = (assets, asset) => { if (asset.name === checksumName) tamper(assets, asset); };
  await expect(publish(github, NEW)).rejects.toThrow(/Canary (asset .+ did not upload intact|draft has missing or extra assets)/);
  expect(world.mutations.at(-1)).toBe(`upload ${checksumName}`);
  expect(world.view()).toEqual(before);
  world.tamper = null;
  await publish(github, NEW);
  expectComplete(world, NEW);
});

test('a digest the API does not report leaves the size and state checks in force', async () => {
  const { world, github } = fakeGitHub({ releases: [completeRelease(1, OLD)], tag: OLD });
  world.tamper = (_assets, asset) => { asset.digest = null; };
  await publish(github, NEW);
  expectComplete(world, NEW);
  expect(world.releases[0].assets.every(asset => asset.digest === null)).toBe(true);
  const second = fakeGitHub({ releases: [completeRelease(1, OLD)], tag: OLD });
  const before = second.world.view();
  second.world.tamper = (_assets, asset) => {
    asset.digest = null;
    if (asset.name === checksumName) asset.size += 1;
  };
  await expect(publish(second.github, NEW)).rejects.toThrow(`Canary asset ${checksumName} did not upload intact`);
  expect(second.world.view()).toEqual(before);
});

test.each([
  ['an immutable canary', { releases: [completeRelease(1, OLD, { immutable: true })], tag: OLD }, 'immutable'],
  ['a full release on the tag', { releases: [completeRelease(1, OLD, { prerelease: false })], tag: OLD }, 'non-prerelease'],
  ['an older build', { releases: [completeRelease(1, NEWER)], tag: NEWER }, `from ${NEWER} to ${NEW}: behind`],
  ['a diverged build', { releases: [completeRelease(1, OLD)], tag: 'f'.repeat(40) }, 'diverged'],
  ['a short hash collision', { releases: [completeRelease(1, OLD)], tag: `${NEW.slice(0, 8)}${'5'.repeat(32)}` }, 'collides'],
])('publication refuses %s before any mutation', async (_case, state, message) => {
  const { world, github } = fakeGitHub(state);
  await expect(publish(github, NEW)).rejects.toThrow(message);
  expect(world.mutations).toEqual([]);
});

test('the dry run reports the plan and refusals without mutating', async () => {
  const drafts = [{ ...completeRelease(7, OLD), draft: true }];
  const { world, github } = fakeGitHub({ releases: [completeRelease(1, OLD), ...drafts], tag: OLD });
  const plan = await planCanary(github, { directory: directories[NEW], commit: NEW, runId: '123' });
  expect(plan).toMatchObject({ wouldSkip: false, refusal: null, previousCommit: OLD, commit: NEW,
    deleteDrafts: [7], replaceRelease: 1, assets: [...canaryArchives(NEW), checksumName] });
  expect(plan.metadata).toMatchObject({ name: 'Canary', prerelease: true, make_latest: 'false', target_commitish: NEW });
  const behind = await planCanary(fakeGitHub({ releases: [completeRelease(1, NEWER)], tag: NEWER }).github,
    { directory: directories[NEW], commit: NEW, runId: '123' });
  expect(behind.refusal).toContain('behind');
  expect(world.mutations).toEqual([]);
});

test('the gate skips only a published canary whose tag and target both equal the built commit', async () => {
  const cases = [
    [{ releases: [completeRelease(1, NEW)], tag: NEW }, { build: false, canary: 'none' }],
    [{ releases: [], tag: null }, { build: true, canary: 'publish' }],
    [{ releases: [completeRelease(1, NEW)], tag: null }, { build: true, canary: 'publish' }],
    [{ releases: [], tag: NEW }, { build: true, canary: 'publish' }],
    [{ releases: [{ ...completeRelease(1, NEW), draft: true }], tag: NEW }, { build: true, canary: 'publish' }],
    [{ releases: [completeRelease(1, FIRST)], tag: NEW }, { build: true, canary: 'publish' }],
    [{ releases: [completeRelease(1, OLD)], tag: OLD }, { build: true, canary: 'publish' }],
  ];
  for (const [state, decision] of cases) {
    expect(await schedule(fakeGitHub(state).github, NEW)).toEqual(decision);
    expect(await decideCanary(fakeGitHub(state).github, {
      event: 'workflow_dispatch', ref: 'refs/heads/main', repo: 'cfal/garcon', mode: 'publish', commit: NEW,
    })).toEqual(decision);
  }
});

test('only schedules and publish dispatches on main reach the API; pushes never build or publish the canary', async () => {
  const offline = { request: () => { throw new Error('Unexpected API request'); } };
  const decide = (event, ref, mode = '', repo = 'cfal/garcon') => decideCanary(offline, { event, ref, repo, mode, commit: NEW });
  expect(await decide('pull_request', 'refs/pull/1/merge')).toEqual({ build: true, canary: 'check' });
  expect(await decide('pull_request', 'refs/pull/1/merge', '', 'fork/garcon')).toEqual({ build: true, canary: 'none' });
  expect(await decide('push', 'refs/heads/main')).toEqual({ build: true, canary: 'none' });
  expect(await decide('push', 'refs/tags/v1.2.3')).toEqual({ build: true, canary: 'none' });
  expect(await decide('workflow_dispatch', 'refs/heads/main', 'none')).toEqual({ build: true, canary: 'none' });
  expect(await decide('workflow_dispatch', 'refs/heads/topic', 'dry-run')).toEqual({ build: true, canary: 'check' });
  expect(await decide('schedule', 'refs/heads/main', '', 'fork/garcon')).toEqual({ build: false, canary: 'none' });
  await expect(decide('workflow_dispatch', 'refs/heads/topic', 'publish')).rejects.toThrow('requires cfal/garcon main');
  await expect(decide('workflow_dispatch', 'refs/heads/main', 'publish', 'fork/garcon')).rejects.toThrow('requires');
  await expect(decide('workflow_dispatch', 'refs/heads/main', 'true')).rejects.toThrow('Unknown canary mode');
});
