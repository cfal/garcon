import { expect, test } from 'bun:test';
import { chmod, copyFile, mkdir, symlink, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type { PullRequestDetail } from '../../../contract/gh.js';
import type {
  PullRequestBrowserList, PullRequestConnectionResponse, PullRequestConnectionsResponse,
} from '../../../contract/pull-request-browser.js';
import type { PullRequestReviewsSnapshot } from '../../../contract/pull-request-reviews.js';
import type { WorkflowRunsResponse } from '../../../contract/workflow-types.js';
import { FAKE_GH_CLI, initializeFixtureRepository } from '../../support/git-fixture.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';

const route = '/api/v1/pull-requests';

test('a repository connection browses and refreshes pulls without running automation', async () => {
  await withIntegrationFixture('pull-request-browser', async ({ client, executionDirs, dirs }) => {
    const projectPath = executionDirs.project;
    await initializeFixtureRepository(projectPath);
    const seed = (head: string) => writeFile(join(projectPath, 'gh-fixture.json'), JSON.stringify({
      label: 'synthetic-browser', pulls: [{ number: 7, headRefOid: head }],
    }));
    const firstHead = 'a'.repeat(40);
    const nextHead = 'b'.repeat(40);
    await seed(firstHead);

    expect(await client.get<PullRequestConnectionsResponse>(route)).toEqual({ connections: [] });
    const connect = (projectPath: string) => client.post<PullRequestConnectionResponse>(route + '/connections', {
      executorId: client.executorId, projectPath,
    });
    await expect(rejectionOf(connect('relative'))).resolves.toMatchObject({ status: 400 });
    const { connection } = await connect(projectPath);
    expect(connection).toMatchObject({
      executorId: client.executorId, projectPath,
      repository: { host: 'github.com', nameWithOwner: 'synthetic-browser/repository' },
      viewerLogin: 'synthetic-browser', scan: { status: 'ok' },
    });
    expect(connection).not.toHaveProperty('settings');
    expect(await client.get<PullRequestConnectionsResponse>(route)).toEqual({ connections: [connection] });
    await expect(rejectionOf(connect(projectPath))).resolves.toMatchObject({ status: 409 });
    const query = new URLSearchParams({ connectionId: connection.id });
    const list = () => client.get<PullRequestBrowserList>(route + '/list?' + query);
    expect(await list()).toMatchObject({ pulls: [{ number: 7, headRefOid: firstHead }] });
    const detail = await client.get<PullRequestDetail>(route + '/detail?' + query + '&number=7');
    expect(detail).toMatchObject({ number: 7, headRefOid: firstHead });

    await seed(nextHead);
    expect(await client.post(route + '/scan', { connectionId: connection.id })).toEqual({ accepted: true });
    const deadline = performance.now() + 10_000;
    let refreshed = await list();
    while (refreshed.pulls[0]?.headRefOid !== nextHead && performance.now() < deadline) {
      await Bun.sleep(50);
      refreshed = await list();
    }
    expect(refreshed).toMatchObject({ connection: { scan: { status: 'ok' } }, pulls: [{ number: 7, headRefOid: nextHead }] });
    expect((await client.get<PullRequestReviewsSnapshot>('/api/v1/pull-request-reviews')).repositories).toEqual([]);
    expect((await client.get<WorkflowRunsResponse>('/api/v1/workflows/runs')).runs).toEqual([]);
    expect((await client.listChats()).sessions).toEqual([]);
    expect(await Bun.file(join(projectPath, 'gh-comments.json')).exists()).toBe(false);
    expect(await Bun.file(join(dirs.project, 'gh-comments.json')).exists()).toBe(false);
  }, {
    projectRoots: 'separate',
    resolveServerEnvironment: dirs => ({ PATH: `${join(dirs.root, 'gh-bin')}:${process.env.PATH}` }),
    prepareWorkspace: async dirs => {
      const bin = join(dirs.root, 'gh-bin');
      await mkdir(bin);
      await copyFile(FAKE_GH_CLI, join(bin, 'gh'));
      await chmod(join(bin, 'gh'), 0o755);
      await symlink(process.execPath, join(bin, 'bun'));
    },
  });
}, 60_000);
