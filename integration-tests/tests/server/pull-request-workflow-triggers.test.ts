import { expect, test } from 'bun:test';
import { chmod, copyFile, mkdir, symlink, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type { PullRequestBrowserList, PullRequestConnectionResponse } from '../../../contract/pull-request-browser.js';
import type {
  PullRequestTriggerConfig, PullRequestTriggerPreviewResponse, PullRequestTriggerResponse,
} from '../../../contract/pull-request-trigger.js';
import type { WorkflowDefinition, WorkflowRunsResponse } from '../../../contract/workflow-types.js';
import { FAKE_GH_CLI, initializeFixtureRepository } from '../../support/git-fixture.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import { waitForRunDetail } from '../../support/workflow-runs.js';

const browser = '/api/v1/pull-requests';
const triggers = browser + '/triggers';
const workflows = '/api/v1/workflows';
const head = 'a'.repeat(40);

async function waitFor<T>(read: () => Promise<T>, accept: (value: T) => boolean): Promise<T> {
  const deadline = performance.now() + 15_000;
  for (;;) {
    const value = await read();
    if (accept(value)) return value;
    if (performance.now() >= deadline) throw new Error('Synthetic PR state did not settle');
    await Bun.sleep(50);
  }
}

test('only a newly eligible head starts its approved workflow and pause prevents further launches', async () => {
  await withIntegrationFixture('pull-request-workflow-trigger', async fixture => {
    const { client, executionDirs, dirs } = fixture;
    const projectPath = executionDirs.project;
    await initializeFixtureRepository(projectPath);
    const seed = (draft: boolean, observedHead = head, login = 'synthetic-reviewer') =>
      writeFile(join(projectPath, 'gh-fixture.json'), JSON.stringify({
        label: 'synthetic-review', login,
        pulls: [
          { number: 3, headRefOid: head },
          { number: 7, headRefOid: observedHead, isDraft: draft },
        ],
      }));
    await seed(true);
    const { connection } = await client.post<PullRequestConnectionResponse>(browser + '/connections', {
      executorId: client.executorId, projectPath,
    });
    const name = 'Synthetic PR capture';
    const definition = await client.post<WorkflowDefinition>(workflows + '/definitions/publish', {
      requestId: crypto.randomUUID(), definitionId: crypto.randomUUID(), name,
      bundle: { entry: 'main.lua', files: { 'main.lua': `
local capture = shell { id = "capture", script = [[printf '%s\\n' "$GARCON_WORKFLOW_INPUT_JSON" >> events.jsonl; printf recorded]] }
return workflow { name = "${name}", inputs = { repository = "text", number = "number", sha = "text" }, run = function(wf, input)
  return capture:run(input).output
end }` } },
    });
    const config: PullRequestTriggerConfig = {
      connectionId: connection.id,
      definitionId: definition.definitionId,
      revision: definition.revision,
      target: { executorId: client.executorId, projectPath, agentId: 'shell' },
      budget: { maxLaunches: 1 },
      fixedInputs: {},
      eventInputs: { repository: 'repository', number: 'number', sha: 'observedHead' },
      filters: { skipDrafts: true, trustedAuthorsOnly: true, onlyWhenReviewRequested: false },
      debounceMinutes: 0,
      dailyLimit: 3,
      maxFirings: 3,
    };
    const query = '?connectionId=' + encodeURIComponent(connection.id);
    const status = () => client.get<PullRequestTriggerResponse>(triggers + query);
    const list = () => client.get<PullRequestBrowserList>(browser + '/list' + query);
    const runs = () => client.get<WorkflowRunsResponse>(workflows + '/runs?origin=pullRequest');
    const scan = async () => {
      const before = (await list()).connection.scan.scannedAt;
      await client.post(browser + '/scan', { connectionId: connection.id });
      return waitFor(list, snapshot => snapshot.connection.scan.scannedAt !== before);
    };
    expect(await status()).toEqual({ trigger: null });
    const preview = await client.post<PullRequestTriggerPreviewResponse>(triggers + '/preview', config);
    expect(preview.preview.bundleDigest).toBe(definition.bundleDigest);
    expect(preview.pulls).toContainEqual({ number: 7, observedHead: head, exclusion: 'draft' });
    expect(await status()).toEqual({ trigger: null });
    expect(await rejectionOf(client.post(triggers + '/enable', {
      config: { ...config, dailyLimit: 2 }, configDigest: preview.configDigest,
    }))).toMatchObject({ status: 409 });
    const { trigger } = await client.post<PullRequestTriggerResponse>(triggers + '/enable', {
      config, configDigest: preview.configDigest,
    });
    if (!trigger) throw new Error('Missing approved trigger');
    expect(trigger).toMatchObject({ enabled: true, baselineEstablished: false, remainingFirings: 3 });
    await waitFor(status, response => response.trigger?.baselineEstablished === true);
    expect((await runs()).runs).toEqual([]);
    expect((await client.listChats()).sessions).toEqual([]);
    expect(await Bun.file(join(projectPath, 'events.jsonl')).exists()).toBe(false);

    await seed(false);
    await scan();
    const first = await waitFor(runs, response => response.runs.length === 1);
    const run = first.runs[0]!;
    expect(run.origin).toMatchObject({
      kind: 'pullRequest', triggerId: trigger.id, repoId: connection.id, prNumber: 7, observedHead: head,
    });
    const detail = await waitForRunDetail(fixture, run.runId, view => view.run.status === 'completed');
    expect(detail.result).toBe('recorded');
    expect(detail.budget).toEqual({ launchesUsed: 1, maxLaunches: 1 });
    const data = { repository: 'synthetic-review/repository', number: 7, sha: head };
    expect(detail.inputs).toEqual(data);
    const effects = async () => (await Bun.file(join(projectPath, 'events.jsonl')).text())
      .trim().split('\n').map(line => JSON.parse(line));
    expect(await effects()).toEqual([data]);
    await waitFor(status, response => response.trigger?.pendingClaim === false);
    expect((await status()).trigger?.remainingFirings).toBe(2);
    await scan();

    expect(await client.post(triggers + '/pause', {
      triggerId: trigger.id, expectedGeneration: trigger.generation,
    })).toMatchObject({ trigger: { enabled: false, remainingFirings: 2 } });
    await seed(false, 'b'.repeat(40));
    await scan();
    expect((await runs()).runs.map(item => item.runId)).toEqual([run.runId]);
    expect(await effects()).toEqual([data]);
    expect(await Bun.file(join(dirs.project, 'gh-comments.json')).exists()).toBe(false);
    expect(await Bun.file(join(projectPath, 'gh-comments.json')).exists()).toBe(false);
  }, {
    projectRoots: 'separate',
    resolveServerEnvironment: dirs => ({
      PATH: `${join(dirs.root, 'gh-bin')}:${process.env.PATH}`,
      GARCON_TERMINAL_SHELL: '/bin/sh',
    }),
    prepareWorkspace: async dirs => {
      const bin = join(dirs.root, 'gh-bin');
      await mkdir(bin);
      await copyFile(FAKE_GH_CLI, join(bin, 'gh'));
      await chmod(join(bin, 'gh'), 0o755);
      await symlink(process.execPath, join(bin, 'bun'));
    },
  });
}, 60_000);
