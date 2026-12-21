import { expect, test } from 'bun:test';
import { chmod, copyFile, mkdir, readFile, symlink, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type { PullRequestConnectionResponse } from '../../../contract/pull-request-browser.js';
import { withE2eFixture } from '../../support/e2e-fixture.js';
import { FAKE_GH_CLI, initializeFixtureRepository } from '../../support/git-fixture.js';
import { SpaDriver } from '../../support/spa-driver.js';

const PR_PATH = '/api/v1/pull-requests';
const PULL_NUMBER = 7;
const PULL_TITLE = 'Synthetic worker pull request';
const WORKER_REPOSITORY = 'synthetic-worker/repository';
const WORKER_DIFF = 'synthetic worker diff body';
const WORKER_COMMENT = 'synthetic worker review comment';

test('a connected remote repository lists its pull requests and loads a diff from its own executor', async () => {
  await withE2eFixture('executor-gh-browser', async fixture => {
    const { client, executionDirs, directAgents } = fixture.integration;
    await initializeFixtureRepository(executionDirs.project);
    const { connection } = await client.post<PullRequestConnectionResponse>(`${PR_PATH}/connections`, {
      executorId: client.executorId, projectPath: executionDirs.project,
    });
    expect(client.executorId).not.toBe('local');
    expect(connection).toMatchObject({
      executorId: client.executorId, projectPath: executionDirs.project,
      repository: { host: 'git.example.invalid', nameWithOwner: WORKER_REPOSITORY },
    });
    const chatId = fixture.integration.newChatId();
    const accepted = await client.startDirectChat({ chatId, projectPath: executionDirs.project, content: 'Synthetic remote pull request chat', agent: directAgents.openAi });
    await client.waitForTurnTerminal(chatId, accepted.turnId);
    const app = new SpaDriver(fixture.page, fixture.integration);
    await app.setViewport(1440, 900);
    await app.openChat(chatId);
    const [listRequest] = await Promise.all([
      fixture.page.waitForRequest(request => new URL(request.url()).pathname === `${PR_PATH}/list`),
      app.openNewWorkspaceWindow('Open Pull Requests'),
    ]);
    expect(new URL(listRequest.url()).searchParams.get('connectionId')).toBe(connection.id);
    const row = `[data-pr-inbox-row="${connection.id}#${PULL_NUMBER}"]`;
    await fixture.page.waitForSelector(row);
    expect(await fixture.page.$eval(row, element => element.textContent)).toContain(PULL_TITLE);

    const callsPath = join(executionDirs.project, 'gh-calls.jsonl');
    const callsBefore = await readFile(callsPath, 'utf8');
    const [detailRequest] = await Promise.all([
      fixture.page.waitForRequest(request => new URL(request.url()).pathname === `${PR_PATH}/detail`),
      fixture.page.$eval(row, element => (element as HTMLButtonElement).click()),
    ]);
    const detailQuery = new URL(detailRequest.url()).searchParams;
    expect(detailQuery.get('connectionId')).toBe(connection.id);
    expect(detailQuery.get('number')).toBe(String(PULL_NUMBER));
    const changesTab = '[data-pr-tab="changes"]';
    await fixture.page.waitForSelector(changesTab);
    await fixture.page.$eval(changesTab, element => (element as HTMLButtonElement).click());
    await fixture.page.waitForFunction((expected) => {
      const text = document.querySelector('[data-pr-detail]')?.textContent;
      return text !== undefined && text !== null && expected.every(value => text.includes(value));
    }, {}, ['example.txt', WORKER_DIFF, WORKER_COMMENT]);

    const callsAfter = await readFile(callsPath, 'utf8');
    expect(callsAfter.startsWith(callsBefore)).toBe(true);
    const calls = callsAfter.slice(callsBefore.length).trim().split('\n').map(line => JSON.parse(line) as string[]);
    expect(calls).toContainEqual(['pr', 'diff', String(PULL_NUMBER), '--repo', `git.example.invalid/${WORKER_REPOSITORY}`]);
    fixture.assertNoBrowserErrors();
  }, {
    executionBackend: 'remote-controller-dials', projectRoots: 'separate',
    resolveServerEnvironment: dirs => ({ PATH: join(dirs.root, 'gh-bin') }),
    prepareRemoteController: async ({ root }) => ({ PATH: join(root, 'local-bin') }),
    prepareWorkspace: async dirs => {
      const bin = join(dirs.root, 'gh-bin');
      const localBin = join(dirs.root, 'local-bin');
      const git = Bun.which('git');
      if (!git) throw new Error('Missing Git for the repository fixture.');
      for (const path of [bin, localBin]) {
        await mkdir(path);
        await symlink(process.execPath, join(path, 'bun'));
        await symlink(git, join(path, 'git'));
      }
      await copyFile(FAKE_GH_CLI, join(bin, 'gh'));
      await chmod(join(bin, 'gh'), 0o755);
      await writeFile(join(dirs.project, 'gh-fixture.json'), JSON.stringify({
        label: 'synthetic-worker',
        pulls: [{ number: PULL_NUMBER, title: PULL_TITLE }],
        diff: `diff --git a/example.txt b/example.txt\n--- a/example.txt\n+++ b/example.txt\n@@ -1 +1 @@\n-initial\n+${WORKER_DIFF}`,
        commentPages: [[{ id: 1, path: 'example.txt', line: 1, side: 'RIGHT', body: WORKER_COMMENT }]],
      }));
    },
  });
}, 60_000);
