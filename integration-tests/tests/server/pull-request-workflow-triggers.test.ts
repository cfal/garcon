import { WORKFLOW_SEMANTICS } from '../../../contract/workflow-types.js';
import { Database } from 'bun:sqlite';
import { expect, test } from 'bun:test';
import { chmod, copyFile, mkdir, readFile, symlink, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { GH_COMMENT_BODY_MAX_LENGTH } from '../../../contract/gh.js';
import type {
  HandoverPullRequestRepository, PullRequestBrowserList, PullRequestConnectionResponse,
} from '../../../contract/pull-request-browser.js';
import {
  DEFAULT_PULL_REQUEST_REVIEW_SETTINGS,
  pullRequestReviewCommentBody,
  type PullRequestReviewRepository,
  type PullRequestReviewRunDetailResponse,
  type PullRequestReviewRunsResponse,
} from '../../../contract/pull-request-reviews.js';
import type {
  AbandonPullRequestWorkflowPostRequest,
  PullRequestTriggerConfig, PullRequestTriggerPreviewResponse, PullRequestTriggerResponse,
  PullRequestWorkflowPostResponse,
} from '../../../contract/pull-request-trigger.js';
import type { WorkflowDefinition, WorkflowRunsResponse } from '../../../contract/workflow-types.js';
import { FAKE_GH_CLI, initializeFixtureRepository } from '../../support/git-fixture.js';
import type { GarconTestClient } from '../../support/garcon-client.js';
import { type IntegrationFixtureOptions, withIntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import { waitForRunDetail } from '../../support/workflow-runs.js';

const browser = '/api/v1/pull-requests';
const triggers = browser + '/triggers';
const legacy = '/api/v1/pull-request-reviews';
const workflows = '/api/v1/workflows';
const head = 'a'.repeat(40);

const fixtureOptions = {
  projectRoots: 'separate',
  resolveServerEnvironment: dirs => ({ GARCON_WORKFLOW_LIVE: '1', GARCON_WORKFLOW_AUTOMATIC: '1',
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

async function ghCalls(project: string): Promise<string[][]> {
  return (await readFile(join(project, 'gh-calls.jsonl'), 'utf8'))
    .trim().split('\n').map(line => JSON.parse(line));
}

async function publishTriggerWorkflow(
  client: GarconTestClient,
  definitionId: string,
  name: string,
  output: string,
  expectedRevision?: number,
): Promise<WorkflowDefinition> {
  return client.post<WorkflowDefinition>(workflows + '/definitions/publish', {
    requestId: crypto.randomUUID(), definitionId, name,
    ...(expectedRevision === undefined ? {} : { expectedRevision }),
    bundle: {
      entry: 'main.py', semanticsVersion: WORKFLOW_SEMANTICS,
      files: { 'main.py': `async def run(wf, inputs):\n    return ${JSON.stringify(output)}\nworkflow(name=${JSON.stringify(name)}, inputs={ "sha": "text" }, run=run)` },
    },
  });
}

function triggerConfig(
  connectionId: string,
  executorId: string,
  projectPath: string,
  definitionId: string,
  revision: number,
): PullRequestTriggerConfig {
  return {
    connectionId, definitionId, revision,
    target: { executorId, projectPath, agentId: 'shell' },
    budget: { maxLaunches: 1 }, fixedInputs: {}, eventInputs: { sha: 'observedHead' },
    filters: { skipDrafts: true, trustedAuthorsOnly: true, onlyWhenReviewRequested: false },
    debounceMinutes: 0, dailyLimit: 2, maxFirings: 2,
  };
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
      bundle: { entry: 'main.py', semanticsVersion: WORKFLOW_SEMANTICS, files: { 'main.py': `capture = shell(name= "capture", script = r"""printf '%s\\n' "$GARCON_WORKFLOW_INPUT_JSON" >> events.jsonl; printf recorded""")
async def run(wf, inputs):
    return (await wf.run(capture, inputs))["output"]
workflow(name="${name}", inputs={ "repository": "text", "number": "number", "sha": "text" }, run=run)` } },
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

test('hands over legacy reviews before enrolling a workflow without starting a second reviewer', async () => {
  await withIntegrationFixture('pull-request-workflow-handover', async fixture => {
    const { client, executionDirs } = fixture;
    const projectPath = executionDirs.project;
    await initializeFixtureRepository(projectPath);
    const seed = (pulls: object[], extra: Record<string, unknown> = {}) =>
      writeFile(join(projectPath, 'gh-fixture.json'), JSON.stringify({ label: 'synthetic-handover', pulls, ...extra }));
    const pull = { number: 7, headRefOid: head };
    await seed([{ ...pull, isDraft: true }]);
    const { repository: original } = await client.post<{ repository: PullRequestReviewRepository }>(legacy + '/repositories', {
      target: {
        type: 'new-chat', executorId: client.executorId, projectPath, agentId: 'shell', model: 'sh',
        apiProviderId: null, modelEndpointId: null, modelProtocol: null, permissionMode: 'default', thinkingMode: 'none',
        agentSettingsById: { shell: { ownerId: 'shell', schemaVersion: 1, values: {} } },
        tags: [], preambleChoice: { mode: 'defaults' },
      },
      settings: {
        ...DEFAULT_PULL_REQUEST_REVIEW_SETTINGS, autoReview: true, debounceMinutes: 0,
        prompt: `printf 'legacy\\n' >> legacy-starts; printf 'Reviewed commit: ${head}\\n'`,
      },
    });
    const query = '?connectionId=' + encodeURIComponent(original.id);
    const list = () => client.get<PullRequestBrowserList>(browser + '/list' + query);
    const status = () => client.get<PullRequestTriggerResponse>(triggers + query);
    const runs = () => client.get<WorkflowRunsResponse>(workflows + '/runs?origin=pullRequest');
    const history = () => client.get<PullRequestReviewRunsResponse>(
      legacy + '/runs?repositoryId=' + encodeURIComponent(original.id) + '&number=7',
    );
    const scan = async (matches: (next: PullRequestBrowserList) => boolean) => {
      const before = (await list()).connection.scan.scannedAt;
      await client.post(browser + '/scan', { connectionId: original.id });
      return waitFor(list, next => next.connection.scan.status === 'ok'
        && next.connection.scan.scannedAt !== before && matches(next));
    };
    const handover = (body: unknown) =>
      client.post<PullRequestConnectionResponse>(browser + '/connections/handover', body);
    const expectedViewerLogin = original.viewerLogin;
    if (!expectedViewerLogin) throw new Error('Missing GitHub viewer at handover consent');
    expect(expectedViewerLogin).toBe('synthetic-handover');
    const request: HandoverPullRequestRepository = {
      connectionId: original.id, expectedUpdatedAt: original.updatedAt, expectedViewerLogin, confirm: true,
    };
    const conflict = (message: string) => ({
      status: 409,
      body: { errorCode: 'PULL_REQUEST_REVIEW_CONFLICT', error: expect.stringContaining(message) },
    });
    expect(await rejectionOf(handover({ ...request, confirm: false }))).toMatchObject({
      status: 400, body: { errorCode: 'PULL_REQUEST_REVIEW_VALIDATION_FAILED' },
    });
    expect(await rejectionOf(handover(request))).toMatchObject(conflict('Disable legacy automatic review and posting'));
    expect((await list()).connection.legacyReview).toBe(true);
    expect((await history()).runs).toEqual([]);

    const { repository: posting } = await client.put<{ repository: PullRequestReviewRepository }>(legacy + '/repositories', {
      id: original.id,
      repository: { target: original.target, settings: { ...original.settings, autoReview: false, autoPost: true } },
    });
    expect(await rejectionOf(handover(request))).toMatchObject(conflict('The repository changed'));
    expect(await rejectionOf(handover({ ...request, expectedUpdatedAt: posting.updatedAt })))
      .toMatchObject(conflict('Disable legacy automatic review and posting'));
    const { repository: disabled } = await client.put<{ repository: PullRequestReviewRepository }>(legacy + '/repositories', {
      id: original.id,
      repository: { target: original.target, settings: { ...posting.settings, autoPost: false } },
    });
    await seed([pull]);
    await scan(next => next.pulls[0]?.isDraft === false);
    await client.post(legacy + '/runs', { repositoryId: original.id, number: 7 });
    const [oldRun] = (await waitFor(history, next => next.runs[0]?.state === 'completed')).runs;
    if (!oldRun) throw new Error('The legacy review did not settle');
    const oldDetail = () => client.get<PullRequestReviewRunDetailResponse>(
      legacy + '/runs/detail?runId=' + encodeURIComponent(oldRun.id),
    );
    const historyBefore = await oldDetail();
    expect(historyBefore.run).toMatchObject({ reviewedSha: head, review: `Reviewed commit: ${head}\n`, post: { status: 'none' } });

    const current = { ...request, expectedUpdatedAt: disabled.updatedAt };
    expect(await rejectionOf(handover({
      connectionId: current.connectionId, expectedUpdatedAt: current.expectedUpdatedAt, confirm: true,
    }))).toMatchObject({
      status: 400, body: { errorCode: 'PULL_REQUEST_REVIEW_VALIDATION_FAILED' },
    });
    await seed([pull], { owner: 'synthetic-wrong-checkout' });
    expect(await rejectionOf(handover(current))).toMatchObject({
      status: 409, body: { errorCode: 'GIT_CONFLICT', error: expect.stringContaining('checkout repository has changed') },
    });
    const scanAs = async (login: string) => {
      await seed([pull], { login });
      const snapshot = await scan(next => next.connection.viewerLogin === login);
      expect(snapshot.connection).toMatchObject({
        id: original.id, legacyReview: true, viewerLogin: login, updatedAt: current.expectedUpdatedAt,
      });
    };
    await scanAs(expectedViewerLogin);
    const otherViewer = 'synthetic-wrong-viewer';
    await seed([pull], { login: otherViewer });
    expect(await rejectionOf(handover(current))).toMatchObject(conflict('The GitHub account changed'));
    expect((await list()).connection.legacyReview).toBe(true);

    await scanAs(expectedViewerLogin);
    await scanAs(otherViewer);
    expect(await rejectionOf(handover(current))).toMatchObject(conflict('The GitHub account changed'));
    expect((await list()).connection).toMatchObject({
      legacyReview: true, viewerLogin: otherViewer, updatedAt: current.expectedUpdatedAt,
    });
    expect((await history()).runs.map(run => run.id)).toEqual([oldRun.id]);
    expect(await oldDetail()).toEqual(historyBefore);
    expect((await runs()).runs).toEqual([]);
    expect((await ghCalls(projectPath)).filter(args => args.includes('POST'))).toEqual([]);
    await scanAs(expectedViewerLogin);
    const { connection } = await handover(current);
    expect(connection).toMatchObject({
      id: original.id, projectPath, executorId: client.executorId,
      repository: { host: 'git.example.invalid', nameWithOwner: 'synthetic-handover/repository' },
      viewerLogin: 'synthetic-handover',
    });
    expect(connection.legacyReview).toBeUndefined();
    expect(await oldDetail()).toEqual(historyBefore);
    expect(await status()).toEqual({ trigger: null });
    expect((await runs()).runs).toEqual([]);
    expect(await rejectionOf(client.post(legacy + '/runs', { repositoryId: original.id, number: 7 })))
      .toMatchObject(conflict('review history is read-only'));
    expect(await rejectionOf(client.post(legacy + '/runs/post', { runId: oldRun.id })))
      .toMatchObject(conflict('review history is read-only'));
    expect(await rejectionOf(client.put(legacy + '/repositories', {
      id: original.id, repository: { target: original.target, settings: original.settings },
    }))).toMatchObject(conflict('review history is read-only'));

    const definition = await client.post<WorkflowDefinition>(workflows + '/definitions/publish', {
      name: 'Handover review', requestId: crypto.randomUUID(), definitionId: crypto.randomUUID(),
      bundle: { entry: 'main.py', semanticsVersion: WORKFLOW_SEMANTICS, files: { 'main.py': `capture = shell(name= "capture", script = r"""printf 'workflow\\n' >> workflow-starts; printf recorded""")
async def run(wf, inputs):
    return (await wf.run(capture, inputs))["output"]
workflow(name="Handover review", inputs={ "sha": "text" }, run=run)` } },
    });
    const config: PullRequestTriggerConfig = {
      connectionId: connection.id, definitionId: definition.definitionId, revision: definition.revision,
      target: { executorId: client.executorId, projectPath, agentId: 'shell' },
      budget: { maxLaunches: 1 }, fixedInputs: {}, eventInputs: { sha: 'observedHead' },
      filters: { skipDrafts: true, trustedAuthorsOnly: true, onlyWhenReviewRequested: false },
      debounceMinutes: 0, dailyLimit: 2, maxFirings: 2,
    };
    await seed([{ ...pull, state: 'CLOSED' }]);
    await scan(next => next.pulls.length === 0);
    const postingConfig = { ...config, postToGithub: true };
    expect(await rejectionOf(client.post(triggers + '/preview', postingConfig)))
      .toMatchObject(conflict('An open pull request is required to verify the posting account'));
    expect(await rejectionOf(client.post(triggers + '/enable', {
      config: postingConfig, configDigest: 'synthetic-no-consent', confirmGithubPosting: true,
    })))
      .toMatchObject(conflict('An open pull request is required to verify the posting account'));
    expect(await status()).toEqual({ trigger: null });

    await seed([pull]);
    await scan(next => next.pulls[0]?.headRefOid === head);
    const preview = await client.post<PullRequestTriggerPreviewResponse>(triggers + '/preview', config);
    await client.post(triggers + '/enable', { config, configDigest: preview.configDigest });
    await waitFor(status, next => next.trigger?.baselineEstablished === true);
    expect((await runs()).runs).toEqual([]);
    const nextHead = 'b'.repeat(40);
    const nextPull = { ...pull, headRefOid: nextHead };
    await seed([nextPull]);
    await scan(next => next.pulls[0]?.headRefOid === nextHead);
    const [workflowRun] = (await waitFor(runs, next => next.runs.length === 1)).runs;
    if (!workflowRun) throw new Error('Missing workflow after handover');
    expect(workflowRun.origin).toMatchObject({ kind: 'pullRequest', repoId: original.id, prNumber: 7, observedHead: nextHead });
    const detail = await waitForRunDetail(fixture, workflowRun.runId, view => view.run.status === 'completed');
    expect(detail.result).toBe('recorded');
    expect(detail.inputs).toEqual({ sha: nextHead });
    await waitFor(status, next => next.trigger?.pendingClaim === false);

    await seed([nextPull], { fail: { 'api graphql': 'HTTP 503: synthetic temporary failure' } });
    await client.post(browser + '/scan', { connectionId: original.id });
    const failed = await waitFor(list, next => next.connection.scan.status === 'failed');
    expect(failed.pulls).toMatchObject([nextPull]);
    expect((await status()).trigger).toMatchObject({ enabled: true, remainingFirings: 1 });
    await seed([nextPull], { owner: 'synthetic-wrong-checkout' });
    await client.post(browser + '/scan', { connectionId: original.id });
    await waitFor(status, next => next.trigger?.enabled === false);
    expect((await list()).connection.scan).toMatchObject({
      status: 'failed', message: expect.stringContaining('checkout repository has changed'),
    });
    const restoredHead = 'c'.repeat(40);
    await seed([{ ...pull, headRefOid: restoredHead }]);
    const restored = await scan(next => next.pulls[0]?.headRefOid === restoredHead);
    const paused = (await status()).trigger;
    expect(paused).toMatchObject({ enabled: false, remainingFirings: 1 });
    if (!paused) throw new Error('Missing paused trigger');
    const staleHead = 'd'.repeat(40);
    await seed([{ ...pull, headRefOid: staleHead }], { holdListReply: true });
    const listRelease = join(projectPath, 'gh-list-release');
    const replacementRelease = join(projectPath, 'gh-replacement-list-release');
    try {
      await client.post(browser + '/scan', { connectionId: original.id });
      await waitFor(() => Bun.file(join(projectPath, 'gh-list-started')).exists(), exists => exists);
      const replacement = await client.post<PullRequestTriggerPreviewResponse>(triggers + '/preview', config);
      expect(await rejectionOf(client.post(triggers + '/enable', {
        config, configDigest: replacement.configDigest, expectedGeneration: paused.generation - 1,
      }))).toMatchObject(conflict('The connection trigger changed'));
      await seed([{ ...pull, headRefOid: restoredHead }], { holdListReply: 'replacement' });
      await client.post(triggers + '/enable', {
        config, configDigest: replacement.configDigest, expectedGeneration: paused.generation,
      });
      await writeFile(listRelease, 'release');
      await waitFor(() => Bun.file(join(projectPath, 'gh-replacement-list-started')).exists(), exists => exists);
      expect(await list()).toEqual(restored);
      expect((await status()).trigger).toMatchObject({
        enabled: true, generation: paused.generation + 1, baselineEstablished: false, remainingFirings: 2,
      });
    } finally {
      await writeFile(listRelease, 'release');
      await writeFile(replacementRelease, 'release');
    }
    const replaced = await waitFor(status, next => next.trigger?.baselineEstablished === true);
    expect(replaced.trigger).toMatchObject({
      enabled: true, generation: paused.generation + 1, remainingFirings: 2,
    });
    expect((await list()).pulls).toMatchObject([{ number: 7, headRefOid: restoredHead }]);
    expect((await runs()).runs.map(run => run.runId)).toEqual([workflowRun.runId]);
    expect((await history()).runs.map(run => run.id)).toEqual([oldRun.id]);
    expect(await oldDetail()).toEqual(historyBefore);
    expect(await readFile(join(projectPath, 'legacy-starts'), 'utf8')).toBe('legacy\n');
    expect(await readFile(join(projectPath, 'workflow-starts'), 'utf8')).toBe('workflow\n');
    expect((await client.listChats()).sessions).toHaveLength(2);
    expect((await ghCalls(projectPath)).filter(args => args.includes('POST'))).toEqual([]);
    expect(await Bun.file(join(projectPath, 'gh-comments.json')).exists()).toBe(false);
  }, fixtureOptions);
}, 100_000);

for (const scenario of [
  'unconfirmed comment', 'moved head', 'mismatched reviewed commit', 'crash before comment',
  'posting actor drift', 'oversized UTF-16 comment', 'blank output', 'non-string output',
] as const) {
  test(`posting keeps workflow success separate from ${scenario}`, async () => {
    await withIntegrationFixture('pull-request-workflow-post', async fixture => {
      const { client, executionDirs } = fixture;
      const projectPath = executionDirs.project;
      await initializeFixtureRepository(projectPath);
      const crashBeforePost = scenario === 'crash before comment';
      const review = (sha: string) => `Synthetic result.\nReviewed commit: ${sha}`;
      const marker = (sha: string) => `<!-- garcon-review synthetic-post/repository#7 ${sha} -->`;
      const reviewedHead = scenario === 'mismatched reviewed commit' ? 'b'.repeat(40) : head;
      const wide = '\u{1F642}';
      const result = scenario === 'oversized UTF-16 comment' ? `return ${JSON.stringify(wide)} * 32768 + "\\nReviewed commit: " + inputs["sha"]` : scenario === 'blank output' ? 'return " \\t"'
        : scenario === 'non-string output' ? 'return {"reviewed": inputs["sha"]}'
        : `return "Synthetic result.\\nReviewed commit: " + ${scenario === 'mismatched reviewed commit' ? JSON.stringify(reviewedHead) : 'inputs["sha"]'}`;
      const expectedResult = scenario === 'oversized UTF-16 comment' ? `${wide.repeat(2 ** 15)}\nReviewed commit: ${head}`
        : scenario === 'blank output' ? ' \t'
          : scenario === 'non-string output' ? { reviewed: head } : review(reviewedHead);
      const decoy = {
        id: 'decoy-comment', number: 7, body: `Synthetic decoy.\n\n${marker(head)}`,
        url: 'https://git.example.invalid/synthetic-post/repository/pull/7#decoy',
        author: { id: 'other-actor', login: 'synthetic-post' },
      };
      const seed = (isDraft: boolean, headRefOid = head, holdPostingActor = crashBeforePost, extra: Record<string, unknown> = {}) =>
        writeFile(join(projectPath, 'gh-fixture.json'), JSON.stringify({
          label: 'synthetic-post', pulls: [{ number: 7, headRefOid, isDraft }],
          holdPostingActor, ...extra,
          ...(scenario === 'unconfirmed comment' ? {
            comments: [decoy],
            commentFailureAfterWrite: 'HTTP 500: synthetic lost acknowledgement',
          } : {}),
        }));
      await seed(true);
      const { connection } = await client.post<PullRequestConnectionResponse>(browser + '/connections', {
        executorId: client.executorId, projectPath,
      });
      const definition = await client.post<WorkflowDefinition>(workflows + '/definitions/publish', {
        name: 'Synthetic post consent', requestId: crypto.randomUUID(), definitionId: crypto.randomUUID(),
        bundle: { entry: 'main.py', semanticsVersion: WORKFLOW_SEMANTICS, files: { 'main.py': `prepare = shell(name= "prepare", script = r"""printf 'synthetic'""")
async def run(wf, inputs):
    await wf.run(prepare, {})
    ${result}
workflow(name="Synthetic post consent", inputs={ "sha": "text" }, run=run)` } },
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
      const detail = await waitForRunDetail(fixture, run.runId, view => view.run.status === 'completed');
      expect(detail.result).toEqual(expectedResult);
      const post = (runId = run.runId) => fixture.client.get<PullRequestWorkflowPostResponse>(triggers + '/post-status?runId=' + encodeURIComponent(runId));
      const commentsPath = join(projectPath, 'gh-comments.json');
      const assertNoComment = async () => {
        expect((await ghCalls(projectPath)).filter(args => args.includes('POST'))).toEqual([]);
        expect(await Bun.file(commentsPath).exists()).toBe(false);
      };
      expect(await post()).toEqual({ post: null });
      if (scenario === 'posting actor drift') {
        const targetLookups = async () => (await ghCalls(projectPath))
          .filter(args => args.some(arg => arg.startsWith('query=') && arg.includes('comments(first:'))).length;
        const assertWrongTargetDoesNotPost = async (reviewTarget: object) => {
          const before = await targetLookups();
          await seed(false, head, false, { reviewTarget });
          await scan();
          await scan();
          expect(await targetLookups()).toBeGreaterThan(before);
          expect(await post()).toEqual({ post: null });
          expect((await status()).trigger?.enabled).toBe(true);
          await assertNoComment();
        };
        await assertWrongTargetDoesNotPost({ number: 8 });
        await assertWrongTargetDoesNotPost({
          repository: { nameWithOwner: 'synthetic-post/other', url: 'https://git.example.invalid/synthetic-post/other' },
        });
        await seed(false, head, false, { viewerId: 'actor:synthetic-replacement' });
        await scan();
        const paused = await waitFor(status, value => value.trigger?.enabled === false);
        expect(paused.trigger).toMatchObject({ baselineEstablished: true, pendingClaim: false, remainingFirings: 0 });
        expect((await list()).connection.viewerLogin).toBe('synthetic-post');
        expect(await post()).toEqual({ post: null });
        await assertNoComment();
      } else if (scenario === 'oversized UTF-16 comment') {
        if (typeof detail.result !== 'string') throw new Error('Missing oversized review text');
        const body = pullRequestReviewCommentBody(detail.result, 'synthetic-post/repository', 7, head);
        expect(body.length).toBeGreaterThan(GH_COMMENT_BODY_MAX_LENGTH);
        expect(Array.from(body).length).toBeLessThan(GH_COMMENT_BODY_MAX_LENGTH);
        await scan();
        const refused = await waitFor(post, value => value.post?.status === 'too-long');
        expect(refused.post?.message).toBe("The review exceeds GitHub's comment limit.");
        await assertNoComment();
      } else if (scenario === 'blank output' || scenario === 'non-string output') {
        await scan();
        const refused = await waitFor(post, value => value.post?.status === 'failed');
        expect(refused.post?.message).toBe('The workflow did not return review text.');
        await assertNoComment();
      } else if (scenario === 'moved head') {
        await seed(false, 'b'.repeat(40));
        await scan();
        await waitFor(post, value => value.post?.status === 'stale');
        expect(await Bun.file(commentsPath).exists()).toBe(false);
      } else if (scenario === 'mismatched reviewed commit') {
        expect(detail.inputs).toEqual({ sha: head });
        await scan();
        const stale = await waitFor(post, value => value.post?.status === 'stale');
        expect(stale.post?.message).toBe('The review does not identify the exact observed head.');
        expect((await list()).pulls).toMatchObject([{ number: 7, headRefOid: head }]);
        expect(await Bun.file(commentsPath).exists()).toBe(false);
      } else if (scenario === 'unconfirmed comment') {
        await scan();
        await waitFor(post, value => value.post?.status === 'unknown');
        await waitFor(() => Bun.file(commentsPath).exists(), exists => exists);
        await scan();
        const settled = await waitFor(post, value => value.post?.status === 'posted');
        const actualUrl = 'https://git.example.invalid/synthetic-post/repository/pull/7#issuecomment-2';
        expect(settled.post).toMatchObject({ actor: preview.postingActor, commentUrl: actualUrl });
        const comments = JSON.parse(await readFile(commentsPath, 'utf8'));
        expect(comments).toEqual([decoy, {
          id: 'comment-2', number: 7, body: `${review(head)}\n\n${marker(head)}`,
          url: actualUrl, author: preview.postingActor,
        }]);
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

test('rejects a replacement approved for a save superseded before enable and enables the latest reviewed save', async () => {
  await withIntegrationFixture('pull-request-workflow-replacement-head', async fixture => {
    const { client, executionDirs } = fixture;
    const projectPath = executionDirs.project;
    await initializeFixtureRepository(projectPath);
    await writeFile(join(projectPath, 'gh-fixture.json'), JSON.stringify({
      label: 'synthetic-replacement', pulls: [{ number: 7, headRefOid: head, isDraft: true }],
    }));
    const { connection } = await client.post<PullRequestConnectionResponse>(browser + '/connections', {
      executorId: client.executorId, projectPath,
    });
    const query = '?connectionId=' + encodeURIComponent(connection.id);
    const status = () => fixture.client.get<PullRequestTriggerResponse>(triggers + query);
    const list = () => fixture.client.get<PullRequestBrowserList>(browser + '/list' + query);
    const runs = () => fixture.client.get<WorkflowRunsResponse>(workflows + '/runs?origin=pullRequest');
    const scan = async () => {
      const before = (await list()).connection.scan.scannedAt;
      await fixture.client.post(browser + '/scan', { connectionId: connection.id });
      return waitFor(list, snapshot => snapshot.connection.scan.status === 'ok'
        && snapshot.connection.scan.scannedAt !== before);
    };
    await scan();
    const definitionId = crypto.randomUUID();
    const name = 'Synthetic replacement trigger';
    const first = await publishTriggerWorkflow(client, definitionId, name, 'synthetic first save');
    expect(first.revision).toBe(1);
    const initialConfig = triggerConfig(connection.id, client.executorId, projectPath, definitionId, first.revision);
    const initialPreview = await client.post<PullRequestTriggerPreviewResponse>(triggers + '/preview', initialConfig);
    const { trigger: enrolled } = await client.post<PullRequestTriggerResponse>(triggers + '/enable', {
      config: initialConfig, configDigest: initialPreview.configDigest,
    });
    if (!enrolled) throw new Error('Missing approved trigger');
    await waitFor(status, response => response.trigger?.baselineEstablished === true);
    const { trigger: paused } = await client.post<PullRequestTriggerResponse>(triggers + '/pause', {
      triggerId: enrolled.id, expectedGeneration: enrolled.generation,
    });
    if (!paused || paused.enabled) throw new Error('Missing paused trigger');
    expect(paused).toMatchObject({ enabled: false, generation: enrolled.generation, config: initialConfig });

    const second = await publishTriggerWorkflow(client, definitionId, name, 'synthetic reviewed save', first.revision);
    expect(second).toMatchObject({ definitionId, revision: 2 });
    const reviewedConfig = triggerConfig(connection.id, client.executorId, projectPath, definitionId, second.revision);
    const reviewedPreview = await client.post<PullRequestTriggerPreviewResponse>(triggers + '/preview', reviewedConfig);
    const third = await publishTriggerWorkflow(client, definitionId, name, 'synthetic reviewed save', second.revision);
    expect(third).toMatchObject({ definitionId, revision: 3 });
    expect(third.bundleDigest).toBe(second.bundleDigest);
    expect(third.bundleDigest).not.toBe(first.bundleDigest);
    expect(await rejectionOf(client.post(triggers + '/enable', {
      config: reviewedConfig, configDigest: reviewedPreview.configDigest,
      expectedGeneration: paused.generation,
    }))).toMatchObject({ status: 409, body: { errorCode: 'WORKFLOW_CONFLICT' } });
    expect((await status()).trigger).toMatchObject({
      id: paused.id, enabled: false, generation: paused.generation, config: initialConfig,
      remainingFirings: paused.remainingFirings,
    });
    expect((await runs()).runs).toEqual([]);

    const latestConfig = triggerConfig(connection.id, client.executorId, projectPath, definitionId, third.revision);
    const latestPreview = await client.post<PullRequestTriggerPreviewResponse>(triggers + '/preview', latestConfig);
    expect(latestPreview.preview.bundleDigest).toBe(third.bundleDigest);
    const { trigger: updated } = await client.post<PullRequestTriggerResponse>(triggers + '/enable', {
      config: latestConfig, configDigest: latestPreview.configDigest,
      expectedGeneration: paused.generation,
    });
    expect(updated).toMatchObject({
      id: paused.id, enabled: true, generation: paused.generation + 1, config: latestConfig,
    });
    if (!updated) throw new Error('Missing updated trigger');
    await waitFor(status, response => response.trigger?.baselineEstablished === true);
    const { trigger: pausedAgain } = await client.post<PullRequestTriggerResponse>(triggers + '/pause', {
      triggerId: updated.id, expectedGeneration: updated.generation,
    });
    if (!pausedAgain || pausedAgain.enabled) throw new Error('Missing paused replacement');
    expect(pausedAgain).toMatchObject({ enabled: false, generation: updated.generation, config: latestConfig });

    const otherDefinitionId = crypto.randomUUID();
    const otherName = 'Synthetic other replacement trigger';
    const otherFirst = await publishTriggerWorkflow(client, otherDefinitionId, otherName, 'synthetic other save');
    const otherConfig = triggerConfig(connection.id, client.executorId, projectPath, otherDefinitionId, otherFirst.revision);
    const otherPreview = await client.post<PullRequestTriggerPreviewResponse>(triggers + '/preview', otherConfig);
    const otherSecond = await publishTriggerWorkflow(client, otherDefinitionId, otherName, 'synthetic other save', otherFirst.revision);
    expect(otherSecond.revision).toBe(2);
    expect(otherSecond.bundleDigest).toBe(otherFirst.bundleDigest);
    expect(await rejectionOf(client.post(triggers + '/enable', {
      config: otherConfig, configDigest: otherPreview.configDigest,
      expectedGeneration: pausedAgain.generation,
    }))).toMatchObject({ status: 409, body: { errorCode: 'WORKFLOW_CONFLICT' } });
    expect((await status()).trigger).toMatchObject({
      id: pausedAgain.id, enabled: false, generation: pausedAgain.generation, config: latestConfig,
    });
    expect((await runs()).runs).toEqual([]);

    const otherLatestConfig = triggerConfig(connection.id, client.executorId, projectPath, otherDefinitionId, otherSecond.revision);
    const otherLatestPreview = await client.post<PullRequestTriggerPreviewResponse>(triggers + '/preview', otherLatestConfig);
    const { trigger: switched } = await client.post<PullRequestTriggerResponse>(triggers + '/enable', {
      config: otherLatestConfig, configDigest: otherLatestPreview.configDigest,
      expectedGeneration: pausedAgain.generation,
    });
    expect(switched).toMatchObject({
      id: pausedAgain.id, enabled: true, generation: pausedAgain.generation + 1, config: otherLatestConfig,
    });
    await waitFor(status, response => response.trigger?.baselineEstablished === true);
  }, fixtureOptions);
}, 100_000);

test('allows initial trigger enrollment to deliberately pin an earlier saved revision', async () => {
  await withIntegrationFixture('pull-request-workflow-earlier-enrollment', async fixture => {
    const { client, executionDirs } = fixture;
    const projectPath = executionDirs.project;
    await initializeFixtureRepository(projectPath);
    await writeFile(join(projectPath, 'gh-fixture.json'), JSON.stringify({
      label: 'synthetic-earlier', pulls: [{ number: 7, headRefOid: head, isDraft: true }],
    }));
    const { connection } = await client.post<PullRequestConnectionResponse>(browser + '/connections', {
      executorId: client.executorId, projectPath,
    });
    const query = '?connectionId=' + encodeURIComponent(connection.id);
    const status = () => fixture.client.get<PullRequestTriggerResponse>(triggers + query);
    const definitionId = crypto.randomUUID();
    const name = 'Synthetic earlier enrollment';
    const first = await publishTriggerWorkflow(client, definitionId, name, 'synthetic first save');
    const second = await publishTriggerWorkflow(client, definitionId, name, 'synthetic second save', first.revision);
    expect(second.revision).toBe(2);
    const earlierConfig = triggerConfig(connection.id, client.executorId, projectPath, definitionId, first.revision);
    const preview = await client.post<PullRequestTriggerPreviewResponse>(triggers + '/preview', earlierConfig);
    expect(preview.preview.bundleDigest).toBe(first.bundleDigest);
    const { trigger } = await client.post<PullRequestTriggerResponse>(triggers + '/enable', {
      config: earlierConfig, configDigest: preview.configDigest,
    });
    expect(trigger).toMatchObject({
      enabled: true, generation: 1, config: { definitionId, revision: first.revision },
    });
    await waitFor(status, response => response.trigger?.baselineEstablished === true);
  }, fixtureOptions);
}, 100_000);
