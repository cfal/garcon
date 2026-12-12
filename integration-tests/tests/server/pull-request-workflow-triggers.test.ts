import { Database } from 'bun:sqlite';
import { expect, test } from 'bun:test';
import { chmod, copyFile, mkdir, readFile, symlink, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type { PullRequestBrowserList, PullRequestConnectionResponse } from '../../../contract/pull-request-browser.js';
import type {
  AbandonPullRequestWorkflowPostRequest,
  PullRequestTriggerConfig, PullRequestTriggerPreviewResponse, PullRequestTriggerResponse,
  PullRequestWorkflowPostResponse,
} from '../../../contract/pull-request-trigger.js';
import type { WorkflowDefinition, WorkflowRunsResponse } from '../../../contract/workflow-types.js';
import { FAKE_GH_CLI, initializeFixtureRepository } from '../../support/git-fixture.js';
import { type IntegrationFixtureOptions, withIntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import { waitForRunDetail } from '../../support/workflow-runs.js';

const browser = '/api/v1/pull-requests';
const triggers = browser + '/triggers';
const workflows = '/api/v1/workflows';
const head = 'a'.repeat(40);

const fixtureOptions = {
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
} satisfies IntegrationFixtureOptions;

async function waitFor<T>(read: () => Promise<T>, accept: (value: T) => boolean): Promise<T> {
  const deadline = performance.now() + 15_000;
  for (;;) {
    const value = await read();
    if (accept(value)) return value;
    if (performance.now() >= deadline) throw new Error('Synthetic PR state did not settle');
    await Bun.sleep(50);
  }
}

test('newly eligible heads, interrupted claims and pause preserve exactly the admitted workflow runs', async () => {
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
      dailyLimit: 4,
      maxFirings: 4,
    };
    const query = '?connectionId=' + encodeURIComponent(connection.id);
    const status = () => fixture.client.get<PullRequestTriggerResponse>(triggers + query);
    const list = () => fixture.client.get<PullRequestBrowserList>(browser + '/list' + query);
    const runs = () => fixture.client.get<WorkflowRunsResponse>(workflows + '/runs?origin=pullRequest');
    const scan = async () => {
      const before = (await list()).connection.scan.scannedAt;
      await fixture.client.post(browser + '/scan', { connectionId: connection.id });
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
    expect(trigger).toMatchObject({ enabled: true, baselineEstablished: false, remainingFirings: 4 });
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
    expect((await status()).trigger?.remainingFirings).toBe(3);
    await scan();

    await fixture.crashAndRestartGarcon({
      beforeStart: async () => {
        using db = new Database(join(dirs.workspace, 'pull-request-reviews.sqlite'), { readwrite: true });
        const change = db.run("UPDATE pr_workflow_claims SET state = 'claimed', run_id = NULL WHERE trigger_id = ? AND run_id = ?", [trigger.id, run.runId]);
        expect(change.changes).toBe(1);
      },
    });
    await scan();
    await waitFor(status, response => response.trigger?.pendingClaim === false);
    expect((await runs()).runs.map(item => item.runId)).toEqual([run.runId]);
    expect(await effects()).toEqual([data]);

    const interruptedHead = 'b'.repeat(40);
    await fixture.crashAndRestartGarcon({
      beforeStart: async () => {
        using db = new Database(join(dirs.workspace, 'pull-request-reviews.sqlite'), { readwrite: true });
        db.run(`INSERT INTO pr_workflow_claims (id, trigger_id, generation, number, head_sha, claimed_at_ms, state)
          VALUES (?, ?, ?, 7, ?, ?, 'claimed')`, [crypto.randomUUID(), trigger.id, trigger.generation, interruptedHead, Date.now()]);
        await seed(false, interruptedHead);
      },
    });
    await scan();
    await waitFor(status, response => response.trigger?.pendingClaim === false);
    expect((await runs()).runs.map(item => item.runId)).toEqual([run.runId]);
    expect(await effects()).toEqual([data]);
    expect((await status()).trigger?.remainingFirings).toBe(2);

    const nextHead = 'c'.repeat(40);
    await seed(false, nextHead);
    await scan();
    const fired = await waitFor(runs, response => response.runs.length === 2);
    const next = fired.runs.find(item => item.runId !== run.runId);
    if (!next) throw new Error('Missing next eligible head');
    expect((await waitForRunDetail(fixture, next.runId, view => view.run.status === 'completed')).inputs)
      .toEqual({ ...data, sha: nextHead });
    await waitFor(status, response => response.trigger?.pendingClaim === false);
    expect(await fixture.client.post(triggers + '/pause', {
      triggerId: trigger.id, expectedGeneration: trigger.generation,
    })).toMatchObject({ trigger: { enabled: false, remainingFirings: 1 } });
    await seed(false, 'd'.repeat(40));
    await scan();
    expect((await runs()).runs.map(item => item.runId).sort()).toEqual([run.runId, next.runId].sort());
    expect(await effects()).toEqual([data, { ...data, sha: nextHead }]);
    expect(await Bun.file(join(dirs.project, 'gh-comments.json')).exists()).toBe(false);
    expect(await Bun.file(join(projectPath, 'gh-comments.json')).exists()).toBe(false);
  }, fixtureOptions);
}, 100_000);

for (const scenario of ['unconfirmed comment', 'moved head', 'crash before comment'] as const) {
  test(`posting keeps workflow success separate from ${scenario}`, async () => {
    await withIntegrationFixture('pull-request-workflow-post', async fixture => {
      const { client, executionDirs } = fixture;
      const projectPath = executionDirs.project;
      await initializeFixtureRepository(projectPath);
      const crashBeforePost = scenario === 'crash before comment';
      const seed = (isDraft: boolean, headRefOid = head, holdPostingActor = crashBeforePost) =>
        writeFile(join(projectPath, 'gh-fixture.json'), JSON.stringify({
          label: 'synthetic-post', pulls: [{ number: 7, headRefOid, isDraft }],
          holdPostingActor,
          ...(scenario === 'unconfirmed comment' ? { commentFailureAfterWrite: 'HTTP 500: synthetic lost acknowledgement' } : {}),
        }));
      await seed(true);
      const { connection } = await client.post<PullRequestConnectionResponse>(browser + '/connections', {
        executorId: client.executorId, projectPath,
      });
      const review = (sha: string) => `Synthetic result.\nReviewed commit: ${sha}`;
      const definition = await client.post<WorkflowDefinition>(workflows + '/definitions/publish', {
        name: 'Synthetic post consent', requestId: crypto.randomUUID(), definitionId: crypto.randomUUID(),
        bundle: { entry: 'main.lua', files: { 'main.lua': `
local prepare = shell { id = "prepare", script = [[printf 'synthetic']] }
return workflow { name = "Synthetic post consent", inputs = { sha = "text" }, run = function(wf, input)
  prepare:run({})
  return "Synthetic result.\\nReviewed commit: " .. input.sha
end }` } },
      });
      const config: PullRequestTriggerConfig = {
        connectionId: connection.id,
        definitionId: definition.definitionId,
        revision: definition.revision,
        target: { executorId: client.executorId, projectPath, agentId: 'shell' },
        budget: { maxLaunches: 1 }, fixedInputs: {}, eventInputs: { sha: 'observedHead' },
        filters: { skipDrafts: true, trustedAuthorsOnly: true, onlyWhenReviewRequested: false },
        debounceMinutes: 0, dailyLimit: crashBeforePost ? 2 : 1, maxFirings: crashBeforePost ? 2 : 1, postToGithub: true,
      };
      const query = '?connectionId=' + encodeURIComponent(connection.id);
      const status = () => fixture.client.get<PullRequestTriggerResponse>(triggers + query);
      const list = () => fixture.client.get<PullRequestBrowserList>(browser + '/list' + query);
      const runs = () => fixture.client.get<WorkflowRunsResponse>(workflows + '/runs?origin=pullRequest');
      const scan = async () => {
        const before = (await list()).connection.scan.scannedAt;
        await fixture.client.post(browser + '/scan', { connectionId: connection.id });
        await waitFor(list, snapshot => snapshot.connection.scan.scannedAt !== before);
      };
      const preview = await client.post<PullRequestTriggerPreviewResponse>(triggers + '/preview', config);
      expect(preview.postingActor).toMatchObject({ id: 'actor:synthetic-post', login: 'synthetic-post' });
      const approval = { config, configDigest: preview.configDigest };
      expect(await rejectionOf(client.post(triggers + '/enable', approval))).toMatchObject({ status: 409 });
      await client.post(triggers + '/enable', { ...approval, confirmGithubPosting: true });
      await waitFor(status, value => value.trigger?.baselineEstablished === true);
      await seed(false);
      await scan();
      const { runs: [run] } = await waitFor(runs, value => value.runs.length === 1);
      if (!run) throw new Error('Missing PR workflow run');
      expect((await waitForRunDetail(fixture, run.runId, view => view.run.status === 'completed')).result).toBe(review(head));
      const post = (runId = run.runId) => fixture.client.get<PullRequestWorkflowPostResponse>(triggers + '/post-status?runId=' + encodeURIComponent(runId));
      const commentsPath = join(projectPath, 'gh-comments.json');
      expect(await post()).toEqual({ post: null });
      if (scenario === 'moved head') {
        await seed(false, 'b'.repeat(40));
        await scan();
        await waitFor(post, value => value.post?.status === 'stale');
        expect(await Bun.file(commentsPath).exists()).toBe(false);
      } else if (scenario === 'unconfirmed comment') {
        await scan();
        await waitFor(post, value => value.post?.status === 'unknown');
        await waitFor(() => Bun.file(commentsPath).exists(), exists => exists);
        await scan();
        const settled = await waitFor(post, value => value.post?.status === 'posted');
        expect(settled.post?.actor).toEqual(preview.postingActor);
        const comments = JSON.parse(await readFile(commentsPath, 'utf8'));
        expect(comments).toMatchObject([{
          number: 7, body: `${review(head)}\n\n<!-- garcon-review synthetic-post/repository#7 ${head} -->`,
        }]);
        expect(comments).toHaveLength(1);
      } else {
        const request: AbandonPullRequestWorkflowPostRequest = { runId: run.runId, confirm: true };
        const abandon = (body: unknown = request) =>
          fixture.client.post<PullRequestWorkflowPostResponse>(triggers + '/post-abandon', body);
        const startedPath = join(projectPath, 'gh-actor-started');
        const releasePath = join(projectPath, 'gh-actor-release');
        const nextHead = 'c'.repeat(40);
        try {
          await scan();
          await waitFor(() => Bun.file(startedPath).exists(), exists => exists);
          expect((await post()).post?.status).toBe('unknown');
          expect(await Bun.file(commentsPath).exists()).toBe(false);
          expect(await rejectionOf(abandon())).toMatchObject({
            status: 409,
            body: { errorCode: 'PULL_REQUEST_REVIEW_CONFLICT', error: expect.stringContaining('still being sent') },
          });
          await fixture.crashAndRestartGarcon({
            beforeStart: async () => {
              await writeFile(releasePath, 'release');
              await seed(false, nextHead, false);
            },
          });
        } finally {
          await writeFile(releasePath, 'release');
        }
        await scan();
        expect((await post()).post?.status).toBe('unknown');
        expect(await Bun.file(commentsPath).exists()).toBe(false);
        expect((await runs()).runs.map(item => item.runId)).toEqual([run.runId]);
        expect((await fetch(fixture.garcon.baseUrl + triggers + '/post-abandon', {
          method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(request),
        })).status).toBe(401);
        expect(await rejectionOf(abandon({ ...request, confirm: false }))).toMatchObject({ status: 400 });
        expect(await rejectionOf(abandon({ ...request, runId: 'not-the-run' }))).toMatchObject({ status: 409 });
        expect((await post()).post?.status).toBe('unknown');
        expect((await abandon()).post).toMatchObject({
          status: 'abandoned', actor: preview.postingActor, abandonedAt: expect.any(String),
        });
        expect(await rejectionOf(abandon())).toMatchObject({ status: 409 });
        const { trigger } = await status();
        expect(trigger).toMatchObject({ enabled: true, generation: 1, remainingFirings: 1 });

        await scan();
        const next = (await waitFor(runs, value => value.runs.length === 2)).runs.find(item => item.runId !== run.runId);
        if (!next) throw new Error('The next eligible PR did not run');
        expect(next.origin).toMatchObject({ kind: 'pullRequest', observedHead: nextHead });
        expect((await waitForRunDetail(fixture, next.runId, view => view.run.status === 'completed')).result).toBe(review(nextHead));
        await scan();
        await waitFor(() => post(next.runId), value => value.post?.status === 'posted');
        expect(await rejectionOf(abandon())).toMatchObject({ status: 409 });
        expect((await post()).post?.status).toBe('abandoned');
        expect((await post(next.runId)).post?.status).toBe('posted');
        const comments = JSON.parse(await readFile(commentsPath, 'utf8'));
        expect(comments).toHaveLength(1);
        expect(comments).toMatchObject([{ number: 7, body: `${review(nextHead)}\n\n<!-- garcon-review synthetic-post/repository#7 ${nextHead} -->` }]);
        expect((await runs()).runs.find(item => item.runId === run.runId)?.status).toBe('completed');
        return;
      }
      expect((await runs()).runs).toMatchObject([{ runId: run.runId, status: 'completed' }]);
    }, fixtureOptions);
  }, 100_000);
}
