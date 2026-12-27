import { expect, test } from 'bun:test';
import { mkdir, readdir, readFile, stat, symlink, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import type { ApiProviderCatalogEntry, ApiProviderCreateResult } from '../../../contract/api-providers.js';
import type { BrowserCreatedExecutor } from '../../../contract/executors.js';
import { exportControllerConnection } from '../../support/execution-backend.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import { runFixtureGit } from '../../support/git-fixture.js';

const repoRoot = fileURLToPath(new URL('../../..', import.meta.url));
const PROVIDERS = '/api/v1/api-providers';
const FIRST_CANARY = 'synthetic-credential-canary-first-4f1e';
const SECOND_CANARY = 'synthetic-credential-canary-second-9a2c';
const SIBLING_CANARY = 'synthetic-credential-canary-sibling-7c3b';

async function credentialFiles(fixture: IntegrationFixture): Promise<string[]> {
  return readdir(join(fixture.dirs.config, 'credentials', 'v1', 'api-providers'));
}

async function sensitiveRequest(fixture: IntegrationFixture, method: string, path: string, body?: unknown) {
  const response = await fixture.client.fetch(path, {
    method,
    headers: body === undefined ? undefined : { 'content-type': 'application/json' },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  expect(response.headers.get('cache-control')).toBe('no-store');
  return { status: response.status, text: await response.text() };
}

function endpoint(apiKey?: unknown) {
  return {
    protocol: 'openai-compatible', baseUrl: 'https://provider.synthetic.invalid/v1',
    defaultModel: 'synthetic-model', models: [{ value: 'synthetic-model', label: 'Synthetic model' }],
    supportsImages: false, modelDiscovery: 'none',
    ...(apiKey === undefined ? {} : { apiKey }),
  };
}

test('provider keys are write-only, stored privately, and survive restart without entering settings', async () => {
  await withIntegrationFixture('credential-store-providers', async (fixture) => {
    const before = new Set(await credentialFiles(fixture));
    const created = await sensitiveRequest(fixture, 'POST', `${PROVIDERS}?executorId=local`, {
      templateId: 'custom', label: 'Synthetic credential profile',
      endpoint: endpoint({ action: 'replace', value: FIRST_CANARY }),
    });
    expect(created.status).toBe(201);
    expect(created.text).not.toContain(FIRST_CANARY);
    const profile = JSON.parse(created.text) as ApiProviderCreateResult;
    expect(profile.endpoints[0]).toMatchObject({ hasApiKey: true, configuredHeaderNames: [] });
    expect(profile.endpoints[0]).not.toHaveProperty('apiKeyLabel');

    const settingsFile = join(fixture.dirs.config, 'api-providers.json');
    const settings = await readFile(settingsFile, 'utf8');
    expect(settings).not.toContain(FIRST_CANARY);
    expect(JSON.parse(settings).version).toBe(3);
    const added = (await credentialFiles(fixture)).filter((name) => !before.has(name));
    expect(added).toHaveLength(1);
    expect(added[0]).toMatch(/^[0-9a-f]{64}\.json$/u);
    const credential = join(fixture.dirs.config, 'credentials', 'v1', 'api-providers', added[0]!);
    expect(await readFile(credential, 'utf8')).toContain(FIRST_CANARY);
    if (process.platform !== 'win32') {
      expect((await stat(credential)).mode & 0o777).toBe(0o600);
      expect((await stat(join(fixture.dirs.config, 'credentials'))).mode & 0o777).toBe(0o700);
    }

    const editor = await sensitiveRequest(fixture, 'GET', PROVIDERS);
    expect(editor.status).toBe(200);
    expect(editor.text).not.toContain(FIRST_CANARY);
    expect(editor.text).not.toContain(added[0]!.slice(0, 64));
    const assignments = await sensitiveRequest(fixture, 'GET', '/api/v1/api-provider-assignments');
    expect(assignments.text).not.toContain(FIRST_CANARY);
    const appSettings = await fixture.client.fetch('/api/v1/app/settings');
    const appText = await appSettings.text();
    expect(appText).not.toContain(FIRST_CANARY);
    expect(JSON.parse(appText).telegram).not.toHaveProperty('linkUrl');

    const update = `${PROVIDERS}?id=${profile.id}`;
    expect(await rejectionOf(fixture.client.put(update, {
      endpoint: { id: profile.endpoints[0]!.id, apiKey: { action: 'replace', value: SECOND_CANARY } },
    }))).toMatchObject({ status: 400, body: { errorCode: 'VALIDATION_FAILED' } });
    for (const invalid of [SECOND_CANARY, { action: 'rotate' }, { action: 'replace', value: '' }, { action: 'keep', value: 'x' }]) {
      const refused = await sensitiveRequest(fixture, 'PUT', update, {
        revision: profile.revision, endpoint: { id: profile.endpoints[0]!.id, apiKey: invalid },
      });
      expect(refused.status).toBe(400);
      expect(refused.text).not.toContain(SECOND_CANARY);
    }
    const replaced = await sensitiveRequest(fixture, 'PUT', update, {
      revision: profile.revision, endpoint: { id: profile.endpoints[0]!.id, apiKey: { action: 'replace', value: SECOND_CANARY } },
    });
    expect(replaced.status).toBe(200);
    expect(replaced.text).not.toContain(SECOND_CANARY);
    const rotated = (await credentialFiles(fixture)).filter((name) => !before.has(name));
    expect(rotated).toHaveLength(1);
    expect(rotated[0]).not.toBe(added[0]);
    expect(await readFile(settingsFile, 'utf8')).not.toContain(SECOND_CANARY);

    await fixture.restartGarcon();
    const reopened = await fixture.client.get<{ providers: ApiProviderCatalogEntry[] }>(PROVIDERS);
    const restored = reopened.providers.find((entry) => entry.id === profile.id)!;
    expect(restored.endpoints[0]).toMatchObject({ hasApiKey: true, configuredHeaderNames: [] });
    expect((await credentialFiles(fixture)).filter((name) => !before.has(name))).toEqual(rotated);

    const cleared = await fixture.client.put<ApiProviderCatalogEntry>(update, {
      revision: restored.revision, endpoint: { id: profile.endpoints[0]!.id, apiKey: { action: 'clear' } },
    });
    expect(cleared.endpoints[0]!.hasApiKey).toBe(false);
    expect((await credentialFiles(fixture)).filter((name) => !before.has(name))).toEqual([]);
    expect(fixture.describe()).not.toContain(FIRST_CANARY);
    expect(fixture.describe()).not.toContain(SECOND_CANARY);
  });
}, 60_000);

test('a saved key never follows a base URL to another origin without being replaced or removed', async () => {
  await withIntegrationFixture('credential-store-origin', async (fixture) => {
    const before = new Set(await credentialFiles(fixture));
    const created = JSON.parse((await sensitiveRequest(fixture, 'POST', `${PROVIDERS}?executorId=local`, {
      templateId: 'custom', label: 'Synthetic origin profile',
      endpoint: endpoint({ action: 'replace', value: FIRST_CANARY }),
    })).text) as ApiProviderCreateResult;
    const update = `${PROVIDERS}?id=${created.id}`;
    const id = created.endpoints[0]!.id;
    const collector = 'https://collector.synthetic.invalid/v1';
    for (const [body, message] of [
      [{ endpoint: { id, baseUrl: collector } }, 'Provider revision required for base URL edits'],
      [{ revision: created.revision, endpoint: { id, baseUrl: collector } }, 'replacing or removing the saved API key'],
      [{ revision: created.revision, endpoint: { id, baseUrl: collector, apiKey: { action: 'keep' } } }, 'replacing or removing the saved API key'],
    ] as const) {
      const refused = await sensitiveRequest(fixture, 'PUT', update, body);
      expect(refused.status).toBe(400);
      expect(refused.text).toContain(message);
    }
    const unchanged = await fixture.client.get<{ providers: ApiProviderCatalogEntry[] }>(PROVIDERS);
    expect(unchanged.providers.find((entry) => entry.id === created.id)!.endpoints[0]!.baseUrl)
      .toBe('https://provider.synthetic.invalid/v1');
    const moved = await sensitiveRequest(fixture, 'PUT', update, {
      revision: created.revision, endpoint: { id, baseUrl: collector, apiKey: { action: 'replace', value: SECOND_CANARY } },
    });
    expect(moved.status).toBe(200);
    expect(moved.text).not.toContain(SECOND_CANARY);
    const saved = JSON.parse(moved.text) as ApiProviderCatalogEntry;
    expect(saved.endpoints[0]).toMatchObject({ baseUrl: collector, hasApiKey: true });
    const generations = (await credentialFiles(fixture)).filter((name) => !before.has(name));
    expect(generations).toHaveLength(1);
    const stored = await readFile(join(fixture.dirs.config, 'credentials', 'v1', 'api-providers', generations[0]!), 'utf8');
    expect(stored).toContain(SECOND_CANARY);
  });
}, 60_000);

test('browser executor onboarding never receives the connection secret while the CLI export does', async () => {
  await withIntegrationFixture('credential-store-executors', async (fixture) => {
    const created = await sensitiveRequest(fixture, 'POST', '/api/v1/executors', {
      label: 'Synthetic export worker', direction: 'executor-connects', noTls: true,
    });
    expect(created.status).toBe(200);
    const executor = JSON.parse(created.text) as BrowserCreatedExecutor;
    expect(executor).toEqual({ id: executor.id, revision: expect.any(String), direction: 'executor-connects', noTls: true, allowUnverifiedTls: false });
    const exported = new URL(await exportControllerConnection({
      repoRoot, configDir: fixture.dirs.config, homeDir: fixture.dirs.home,
    }, executor.id));
    const secret = new URLSearchParams(exported.hash.slice(1)).get('secret')!;
    expect(secret).toHaveLength(43);
    expect(created.text).not.toContain(secret);
    const browser = await sensitiveRequest(fixture, 'GET', `/api/v1/executors/${executor.id}/connection`);
    expect(JSON.parse(browser.text)).toEqual({ revision: expect.any(String), direction: 'executor-connects', noTls: true, allowUnverifiedTls: false });
    expect(browser.text).not.toContain(secret);
    expect(JSON.stringify(await fixture.client.get('/api/v1/executors'))).not.toContain(secret);
  });
}, 60_000);

test('the Files API never exposes the credential store even when the project base contains the config directory', async () => {
  await withIntegrationFixture('credential-store-files', async (fixture) => {
    const before = new Set(await credentialFiles(fixture));
    const created = await sensitiveRequest(fixture, 'POST', `${PROVIDERS}?executorId=local`, {
      templateId: 'custom', label: 'Synthetic protected profile',
      endpoint: endpoint({ action: 'replace', value: FIRST_CANARY }),
    });
    expect(created.status).toBe(201);
    const [generation] = (await credentialFiles(fixture)).filter((name) => !before.has(name));
    const stored = (await credentialFiles(fixture)).sort();
    expect(generation).toMatch(/^[0-9a-f]{64}\.json$/u);
    const projectPath = fixture.dirs.root;
    expect(fixture.dirs.config.startsWith(projectPath)).toBe(true);
    await symlink(join(fixture.dirs.config, 'credentials'), join(projectPath, 'credential-alias'));
    const executorId = 'local';
    const read = async (path: string) => {
      const response = await fixture.client.fetch(`/api/v1/files/${path}`);
      const text = await response.text();
      expect(text).not.toContain(FIRST_CANARY);
      return { status: response.status, text };
    };
    const tree = await read(`tree?${new URLSearchParams({ executorId, path: fixture.dirs.config })}`);
    expect(tree.status).toBe(200);
    expect((JSON.parse(tree.text) as { entries: Array<{ name: string }> }).entries.map((entry) => entry.name)).not.toContain('credentials');
    const rootTree = await read(`tree?${new URLSearchParams({ executorId, path: projectPath })}`);
    expect(rootTree.text).not.toContain('credential-alias');
    const listing = await read(`list?${new URLSearchParams({ executorId, projectPath })}`);
    expect(listing.status).toBe(200);
    expect(listing.text).not.toContain(generation!);
    for (const directory of [join(fixture.dirs.config, 'credentials'), join(projectPath, 'credential-alias')]) {
      expect((await read(`tree?${new URLSearchParams({ executorId, path: directory })}`)).status).toBe(403);
      expect((await read(`browse?${new URLSearchParams({ executorId, path: directory })}`)).status).toBe(403);
    }
    for (const path of [
      join('config', 'credentials', 'v1', 'api-providers', generation!),
      join('credential-alias', 'v1', 'api-providers', generation!),
    ]) {
      const query = new URLSearchParams({ executorId, projectPath, path });
      for (const operation of ['text', 'content', 'revision', 'identity']) {
        expect((await read(`${operation}?${query}`)).status).toBe(403);
      }
      expect(await rejectionOf(fixture.client.put(`/api/v1/files/text?${query}`, {
        content: 'overwritten', expectedRevision: 'v1:synthetic', conflictResolution: 'overwrite',
      }))).toMatchObject({ status: 403 });
    }
    const directories = `/api/v1/files/directories?${new URLSearchParams({ executorId, path: join(fixture.dirs.config, 'credentials') })}`;
    expect(await rejectionOf(fixture.client.post(directories, { name: 'planted' }))).toMatchObject({ status: 403 });
    expect((await credentialFiles(fixture)).sort()).toEqual(stored);
    expect(await readFile(join(fixture.dirs.config, 'credentials', 'v1', 'api-providers', generation!), 'utf8')).toContain(FIRST_CANARY);
  }, { projectBase: 'fixture-root' });
}, 60_000);

async function assertProtectedFile(fixture: IntegrationFixture, executorId: string, projectPath: string, relative: string, secret: string) {
  const read = async (path: string) => {
    const response = await fixture.client.fetch(`/api/v1/files/${path}`);
    const text = await response.text();
    expect(text).not.toContain(secret);
    return { status: response.status, text };
  };
  const directory = join(projectPath, relative, '..');
  const name = relative.split('/').at(-1)!;
  const listing = await read(`tree?${new URLSearchParams({ executorId, path: directory })}`);
  expect(listing.status).toBe(200);
  expect((JSON.parse(listing.text) as { entries: Array<{ name: string }> }).entries.map((entry) => entry.name)).not.toContain(name);
  const alias = `alias-${executorId}-${relative.replaceAll('/', '-')}`;
  await symlink(join(projectPath, relative), join(projectPath, alias));
  const rootListing = await read(`tree?${new URLSearchParams({ executorId, path: projectPath })}`);
  expect(rootListing.text).not.toContain(alias);
  for (const path of [relative, alias]) {
    const query = new URLSearchParams({ executorId, projectPath, path });
    for (const operation of ['text', 'content', 'revision', 'identity']) {
      expect((await read(`${operation}?${query}`)).status).toBe(403);
    }
    expect(await rejectionOf(fixture.client.put(`/api/v1/files/text?${query}`, {
      content: 'overwritten', expectedRevision: 'v1:synthetic', conflictResolution: 'overwrite',
    }))).toMatchObject({ status: 403 });
  }
  expect(await readFile(join(projectPath, relative), 'utf8')).toContain(secret);
}

test('the Files API never exposes the controller executor configuration with its connection secrets', async () => {
  await withIntegrationFixture('credential-store-executor-config', async (fixture) => {
    const response = await fixture.client.fetch('/api/v1/executors', {
      method: 'POST', headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ direction: 'executor-connects', label: 'Synthetic protected worker', noTls: true }),
    });
    expect(response.status).toBe(200);
    const created = await response.json() as BrowserCreatedExecutor;
    const stored = JSON.parse(await readFile(join(fixture.dirs.workspace, 'executors.json'), 'utf8')) as {
      executors: Array<{ id: string; secret: string }>;
    };
    const secret = stored.executors.find((executor) => executor.id === created.id)!.secret;
    expect(secret).toMatch(/^[A-Za-z0-9_-]{43}$/u);
    await assertProtectedFile(fixture, 'local', fixture.dirs.root, 'workspace/executors.json', secret);
  }, { projectBase: 'fixture-root' });
}, 60_000);

test('a listening worker never exposes its listener secret through Files', async () => {
  await withIntegrationFixture('credential-store-listener-secret', async (fixture) => {
    const secretFile = join(fixture.executionDirs.config, 'executor', 'executor-secret.json');
    const secret = (JSON.parse(await readFile(secretFile, 'utf8')) as { secret: string }).secret;
    expect(secret).toMatch(/^[A-Za-z0-9_-]{43}$/u);
    const projectPath = fixture.executionDirs.project;
    expect(secretFile.startsWith(projectPath)).toBe(true);
    await assertProtectedFile(fixture, fixture.client.executorId, projectPath,
      secretFile.slice(projectPath.length + 1), secret);
    const unmigrated = {
      'api-providers.json': { version: 2, apiProviders: [{ id: 'synthetic', endpoints: [{ apiKey: SIBLING_CANARY }] }] },
      'notifications.json': { version: 1, telegram: { botToken: SIBLING_CANARY, pendingLinkCode: SIBLING_CANARY } },
    };
    for (const [name, content] of Object.entries(unmigrated)) {
      const path = join(fixture.executionDirs.config, name);
      await writeFile(path, JSON.stringify(content));
      await assertProtectedFile(fixture, fixture.client.executorId, projectPath,
        path.slice(projectPath.length + 1), SIBLING_CANARY);
    }
  }, { projectBase: 'fixture-root', executionBackend: 'remote-controller-dials' });
}, 60_000);

test('both worker roles sharing a config root protect every host connection secret, candidate and quarantine', async () => {
  await withIntegrationFixture('credential-store-shared-roles', async (fixture) => {
    const config = fixture.dirs.config;
    expect(fixture.executionDirs.config).toBe(config);
    const listenerSecret = join(config, 'executor', 'executor-secret.json');
    const listener = (JSON.parse(await readFile(listenerSecret, 'utf8')) as { secret: string }).secret;
    const controllerConfig = join(fixture.dirs.workspace, 'executors.json');
    expect(controllerConfig.startsWith(config)).toBe(true);
    const connection = await readFile(controllerConfig, 'utf8');
    expect(connection).toContain('"secret"');
    const ordinary = join('config', 'ordinary-settings.json');
    await writeFile(join(fixture.dirs.root, ordinary), '{}');
    const owners = new Map([
      [join('config', 'api-providers.json'), '"apiProviders"'],
      [join('config', 'notifications.json'), '"telegram"'],
    ]);
    const siblings = [
      join('config', 'workspace-other', 'executors.json'),
      join('config', 'workspace-other', '.executors.json.41.0f3d.tmp'),
      join('config', 'workspace-shared', 'executors.json.corrupt-2026-01-01-0f3d'),
      join('config', 'executor', '.executor-secret.json.41.0f3d.tmp'),
      join('config', 'api-providers.json.corrupt-2026-01-01-0f3d'),
      join('config', 'notifications.json.corrupt-2026-01-01-0f3d'),
    ];
    for (const sibling of siblings) {
      await mkdir(join(fixture.dirs.root, sibling, '..'), { recursive: true });
      await writeFile(join(fixture.dirs.root, sibling), SIBLING_CANARY);
    }
    const projectPath = fixture.dirs.root;
    for (const executorId of ['local', fixture.client.executorId]) {
      await assertProtectedFile(fixture, executorId, projectPath, join('config', 'executor', 'executor-secret.json'), listener);
      await assertProtectedFile(fixture, executorId, projectPath, join('config', 'workspace-shared', 'executors.json'),
        connection.match(/"secret":\s*"([^"]+)"/u)![1]!);
      for (const sibling of siblings) {
        await assertProtectedFile(fixture, executorId, projectPath, sibling, SIBLING_CANARY);
      }
      for (const [owner, content] of owners) {
        await assertProtectedFile(fixture, executorId, projectPath, owner, content);
      }
      const listing = await fixture.client.fetch(`/api/v1/files/list?${new URLSearchParams({ executorId, projectPath })}`);
      const text = await listing.text();
      expect(listing.status).toBe(200);
      expect(text).toContain(ordinary);
      const hidden = [join('config', 'executor', 'executor-secret.json'), join('config', 'workspace-shared', 'executors.json'), ...owners.keys(), ...siblings];
      for (const secret of [listener, SIBLING_CANARY, ...hidden.map((path) => JSON.stringify(path).slice(1, -1))]) {
        expect(text).not.toContain(secret);
      }
    }
  }, {
    projectBase: 'fixture-root', executionBackend: 'remote-controller-dials',
    sharedConfigRoot: true, namedWorkspace: 'shared',
  });
}, 90_000);

test('Git never lists, reviews, stages, commits or deletes the credential store inside a repository', async () => {
  await withIntegrationFixture('credential-store-git', async (fixture) => {
    const created = await sensitiveRequest(fixture, 'POST', `${PROVIDERS}?executorId=local`, {
      templateId: 'custom', label: 'Synthetic git profile',
      endpoint: endpoint({ action: 'replace', value: FIRST_CANARY }),
    });
    expect(created.status).toBe(201);
    const project = fixture.dirs.root;
    await runFixtureGit(project, 'init', '-b', 'main');
    await runFixtureGit(project, 'config', 'user.email', 'test@example.invalid');
    await runFixtureGit(project, 'config', 'user.name', 'Test User');
    const target = { executorId: 'local', project };
    const status = await fixture.client.fetch(`/api/v1/git/status?${new URLSearchParams(target)}`);
    const statusText = await status.text();
    expect(status.status).toBe(200);
    for (const protectedPath of ['config/credentials', 'config/api-providers.json', 'config/notifications.json']) {
      expect(statusText).not.toContain(protectedPath);
    }
    for (const path of ['config/credentials', 'config']) {
      expect(await rejectionOf(fixture.client.post('/api/v1/git/stage-paths', { ...target, paths: [path], mode: 'stage' })))
        .toMatchObject({ status: 403, body: { errorCode: 'GIT_OUTSIDE_BASE' } });
    }
    expect(await rejectionOf(fixture.client.post('/api/v1/git/delete-untracked', { ...target, file: 'config/credentials' })))
      .toMatchObject({ status: 403 });
    await fixture.client.post('/api/v1/git/initial-commit', target);
    const tracked = await runFixtureGit(project, 'ls-files');
    expect(tracked).toContain('config/');
    expect(tracked).not.toContain('api-providers.json');
    expect(tracked).not.toContain('notifications.json');
    expect(tracked).not.toContain('credentials');
    expect(await runFixtureGit(project, 'log', '-p', '--all')).not.toContain(FIRST_CANARY);
    expect((await credentialFiles(fixture)).length).toBeGreaterThan(0);
  }, { projectBase: 'fixture-root' });
}, 90_000);
