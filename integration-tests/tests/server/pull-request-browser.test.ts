import { expect, test } from 'bun:test';
import { chmod, copyFile, mkdir, readFile, symlink, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type { ExecutionGhResults } from '../../../contract/git-execution.js';
import type { WorkflowRunsResponse } from '../../../contract/workflow-types.js';
import { FAKE_GH_CLI, initializeFixtureRepository } from '../../support/git-fixture.js';
import { type IntegrationFixtureOptions, withIntegrationFixture } from '../../support/integration-fixture.js';

const fixtureOptions = {
  projectRoots: 'separate',
  resolveServerEnvironment: dirs => ({
    PATH: `${join(dirs.root, 'gh-bin')}:${process.env.PATH}`,
  }),
  prepareWorkspace: async dirs => {
    const bin = join(dirs.root, 'gh-bin');
    await mkdir(bin);
    await copyFile(FAKE_GH_CLI, join(bin, 'gh'));
    await chmod(join(bin, 'gh'), 0o755);
    await symlink(process.execPath, join(bin, 'bun'));
  },
} satisfies IntegrationFixtureOptions;

async function ghCalls(project: string): Promise<string[][]> {
  return (await readFile(join(project, 'gh-calls.jsonl'), 'utf8'))
    .trim().split('\n').map(line => JSON.parse(line));
}

test('the selected project browses and refreshes pulls without running automation', async () => {
  await withIntegrationFixture('pull-request-browser', async ({ client, executionDirs }) => {
    const projectPath = executionDirs.project;
    await initializeFixtureRepository(projectPath);
    const seed = (head: string) => writeFile(join(projectPath, 'gh-fixture.json'), JSON.stringify({
      label: 'synthetic-browser', pulls: [{ number: 7, headRefOid: head, reviewDecision: 'APPROVED' }],
      statusChecks: [{ __typename: 'CheckRun', name: 'Synthetic build', status: 'COMPLETED', conclusion: 'SUCCESS' }],
    }));
    const firstHead = 'a'.repeat(40);
    const nextHead = 'b'.repeat(40);
    await seed(firstHead);

    const executorId = client.executorId;
    const query = new URLSearchParams({ executorId, project: projectPath });
    const list = () => client.get<ExecutionGhResults['listPullRequests']>(`/api/v1/gh/pull-requests?${query}`);
    const initial = await list();
    expect(initial).toMatchObject({
      executorId, viewerLogin: 'synthetic-browser', repo: { nameWithOwner: 'synthetic-browser/repository' },
      pulls: [{ number: 7, headRefOid: firstHead }],
    });
    const detailQuery = new URLSearchParams({
      executorId, project: projectPath, repositoryHost: new URL(initial.repo!.url).hostname,
      repositoryName: initial.repo!.nameWithOwner, number: '7',
    });
    const detail = () => client.get<ExecutionGhResults['getPullRequest']>(`/api/v1/gh/pull-request?${detailQuery}`);
    const first = await detail();
    expect(first).toMatchObject({
      executorId, number: 7, headRefOid: firstHead, reviewDecision: 'approved',
      checks: [{ name: 'Synthetic build', state: 'success' }],
    });
    expect(first.fileBodies['example.txt'].patch).toContain('+changed');
    await seed(nextHead);
    expect(await list()).toMatchObject({ executorId, pulls: [{ number: 7, headRefOid: nextHead }] });
    expect(await detail()).toMatchObject({ executorId, number: 7, headRefOid: nextHead });
    expect((await ghCalls(projectPath)).filter(args => args.includes('POST'))).toEqual([]);
    expect((await client.get<WorkflowRunsResponse>('/api/v1/workflows/runs')).runs).toEqual([]);
    expect((await client.listChats()).sessions).toEqual([]);
  }, fixtureOptions);
}, 60_000);
