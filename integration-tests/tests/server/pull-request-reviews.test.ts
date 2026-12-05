import { expect, test } from 'bun:test';
import { chmod, copyFile, mkdir, readFile, symlink, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import {
  DEFAULT_PULL_REQUEST_REVIEW_SETTINGS,
  type PullRequestReviewMutationResponse,
  type PullRequestReviewRun,
  type PullRequestReviewsSnapshot,
} from '../../../contract/pull-request-reviews.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';
import { initializeFixtureRepository } from '../../support/git-fixture.js';
import { waitForFileText } from '../../support/executor-bulk-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import { claudeText, claudeToolUse } from '../../support/fake-claude-model.js';
import { startScriptedClaudeTestEnvironment } from '../../support/scripted-claude.js';
import { withTimeout } from '../../support/deferred.js';

const HEAD = 'a'.repeat(40);
const NEXT_HEAD = 'b'.repeat(40);

async function prepareGitHub(dirs: { root: string }): Promise<void> {
  const bin = join(dirs.root, 'gh-bin');
  await mkdir(bin);
  await copyFile(new URL('../../../legacy/server/remote/__tests__/fixtures/fake-gh.js', import.meta.url), join(bin, 'gh'));
  await chmod(join(bin, 'gh'), 0o755);
  await symlink(process.execPath, join(bin, 'bun'));
}

async function latestRun(fixture: IntegrationFixture, until: (run: PullRequestReviewRun | null) => boolean, number = 7, repositoryId?: string): Promise<PullRequestReviewRun | null> {
  const deadline = Date.now() + 30_000;
  for (;;) {
    const snapshot = await fixture.client.get<PullRequestReviewsSnapshot>('/api/v1/pull-request-reviews');
    const run = snapshot.inbox.find(entry => entry.pull.number === number
      && (repositoryId === undefined || entry.repositoryId === repositoryId))?.latestRun ?? null;
    if (until(run) || Date.now() > deadline) return run;
    await Bun.sleep(100);
  }
}

for (const executionBackend of ['in-process', 'remote-controller-dials', 'remote-executor-dials'] as const) {
  test(`reviews a pull request in a chat and posts it once through the executor's gh (${executionBackend})`, async () => {
    await withIntegrationFixture(`pull-request-reviews-${executionBackend}`, async fixture => {
      const executorId = fixture.client.executorId;
      const project = fixture.executionDirs.project;
      await initializeFixtureRepository(project);
      const fixturePath = join(project, 'gh-fixture.json');
      await writeFile(fixturePath, JSON.stringify({
        label: 'synthetic-worker', commentResponse: '{', holdCommentReply: true,
        pulls: [{ number: 7, headRefOid: HEAD, reviewRequests: ['synthetic-worker'] }],
      }));

      // The shell agent's output is its final response, so the "review" is deterministic.
      const connected = await fixture.client.post<PullRequestReviewMutationResponse>('/api/v1/pull-request-reviews/repositories', {
        target: {
          type: 'new-chat', ...(executorId === 'local' ? {} : { executorId }), agentId: 'shell', model: 'sh', projectPath: project,
          apiProviderId: null, modelEndpointId: null, modelProtocol: null, permissionMode: 'default', thinkingMode: 'none',
          agentSettingsById: { shell: { ownerId: 'shell', schemaVersion: 1, values: {} } }, tags: [], preambleChoice: { mode: 'defaults' },
        },
        settings: { ...DEFAULT_PULL_REQUEST_REVIEW_SETTINGS, autoPost: true, prompt: `printf 'No findings.\\n\\nReviewed commit: ${HEAD}\\n'` },
      });
      const [repository] = connected.snapshot.repositories;
      expect(repository).toMatchObject({ nameWithOwner: 'synthetic-worker/repository', viewerLogin: 'synthetic-worker', scan: { status: 'ok' } });
      expect(connected.snapshot.inbox.map((entry) => [entry.pull.number, entry.pull.reviewRequest])).toEqual([[7, 'me']]);

      const commentStarted = join(project, 'gh-comment-started');
      await writeFile(commentStarted, '');
      let localRun: PullRequestReviewRun | null = null;
      if (executionBackend !== 'in-process') {
        const localProject = fixture.dirs.project;
        await initializeFixtureRepository(localProject);
        await writeFile(join(localProject, 'gh-fixture.json'), JSON.stringify({
          label: 'synthetic-worker', pulls: [{ number: 7, headRefOid: HEAD }],
        }));
        const localReply = await fixture.client.post<PullRequestReviewMutationResponse>('/api/v1/pull-request-reviews/repositories', {
          target: { ...repository.target, executorId: 'local', projectPath: localProject },
          settings: { ...repository.settings, autoPost: false },
        });
        const local = localReply.snapshot.repositories.find(entry => entry.id !== repository.id);
        if (!local) throw new Error('Local checkout was not connected.');
        await fixture.client.post('/api/v1/pull-request-reviews/runs', { repositoryId: local.id, number: 7 });
        localRun = await latestRun(fixture, run => run?.state === 'completed', 7, local.id);
        expect(localRun?.state).toBe('completed');
      }
      await fixture.client.post('/api/v1/pull-request-reviews/runs', { repositoryId: repository.id, number: 7 });
      try {
        await waitForFileText(commentStarted, text => text === 'ready', AbortSignal.timeout(10_000));
        const delivered = await latestRun(fixture, () => true, 7, repository.id);
        expect(delivered).toMatchObject({ state: 'completed', post: { status: 'unknown' } });
        expect(JSON.parse(await readFile(join(project, 'gh-comments.json'), 'utf8'))).toHaveLength(1);
        const abandon = await rejectionOf(fixture.client.post('/api/v1/pull-request-reviews/runs/abandon', {
          runId: delivered!.id, confirm: true,
        }));
        expect(abandon).toMatchObject({ status: 409, message: expect.stringContaining('The review is still being posted.') });
        if (localRun) {
          const duplicate = await rejectionOf(fixture.client.post('/api/v1/pull-request-reviews/runs/post', {
            runId: localRun.id,
          }));
          expect(duplicate).toMatchObject({ status: 409, message: expect.stringContaining('already being posted') });
          expect(await Bun.file(join(fixture.dirs.project, 'gh-comments.json')).exists()).toBe(false);
        }
      } finally {
        await writeFile(join(project, 'gh-comment-release'), 'ready');
      }
      const unconfirmed = await latestRun(fixture, (run) => run?.post.status === 'unknown' && Boolean(run.post.message?.includes('Post again'))
        || run?.post.status === 'failed' || run?.state === 'failed', 7, repository.id);
      expect(unconfirmed).toMatchObject({ state: 'completed', reviewedSha: HEAD, post: { status: 'unknown' } });
      expect(unconfirmed!.post.actor?.id).toBeString();
      await writeFile(fixturePath, JSON.stringify({
        label: 'synthetic-worker', login: 'other-viewer', commentResponse: '{',
        pulls: [{ number: 7, headRefOid: HEAD }],
      }));
      await fixture.client.post('/api/v1/pull-request-reviews/runs/post', { runId: unconfirmed!.id });
      const switched = await latestRun(fixture, () => true, 7, repository.id);
      expect(switched?.post).toMatchObject({ status: 'posted', actor: unconfirmed!.post.actor });
      expect(JSON.parse(await readFile(join(project, 'gh-comments.json'), 'utf8'))).toHaveLength(1);
      await writeFile(fixturePath, JSON.stringify({
        label: 'synthetic-worker', commentResponse: '{', pulls: [{ number: 7, headRefOid: HEAD }],
      }));
      await fixture.client.post('/api/v1/pull-request-reviews/runs/post', { runId: unconfirmed!.id });
      const posted = await latestRun(fixture, (run) => run?.post.status === 'posted' || run?.state === 'failed', 7, repository.id);
      expect(posted).toMatchObject({ state: 'completed', reviewedSha: HEAD, chatAvailable: true, post: { status: 'posted' } });
      const comments = JSON.parse(await readFile(join(project, 'gh-comments.json'), 'utf8')) as { id: string; url: string; number: number; body: string }[];
      expect(comments).toHaveLength(1);
      expect(comments[0]).toMatchObject({
        id: 'comment-1', url: expect.any(String), number: 7,
        body: `No findings.\n\nReviewed commit: ${HEAD}\n\n<!-- garcon-review synthetic-worker/repository#7 ${HEAD} -->`,
      });
      const { run: stored } = await fixture.client.get<{ run: { review: string } }>(
        `/api/v1/pull-request-reviews/runs/detail?runId=${posted!.id}`,
      );
      expect(stored.review).toBe(`No findings.\n\nReviewed commit: ${HEAD}\n`);
      if (localRun) {
        await fixture.client.delete('/api/v1/pull-request-reviews/repositories', { id: localRun.repositoryId });
      }

      await writeFile(fixturePath, JSON.stringify({ label: 'synthetic-worker', pulls: [{ number: 7, headRefOid: NEXT_HEAD }] }));
      await fixture.client.post('/api/v1/pull-request-reviews/scan', { repositoryId: repository.id });
      expect(await latestRun(fixture, (run) => run?.state === 'outdated')).toMatchObject({ state: 'outdated', post: { status: 'posted' } });

      // A file barrier keeps the next review active across a push and scan.
      await fixture.client.put('/api/v1/pull-request-reviews/repositories', {
        id: repository.id,
        repository: {
          target: repository.target,
          settings: {
            ...repository.settings, autoReview: true, debounceMinutes: 0, autoPost: false,
            prompt: `printf 'started\\n' >> review-starts\nwhile [ ! -f review-release ]; do sleep 0.05; done\nprintf 'Reviewed commit: ${NEXT_HEAD}\\n'`,
          },
        },
      });
      const running = await latestRun(fixture, (run) => run?.state === 'reviewing');
      expect(running).toMatchObject({ state: 'reviewing', headSha: NEXT_HEAD });
      const pushedHead = 'c'.repeat(40);
      await writeFile(fixturePath, JSON.stringify({ label: 'synthetic-worker', pulls: [
        { number: 7, headRefOid: pushedHead }, { number: 8, headRefOid: NEXT_HEAD }, { number: 9, headRefOid: NEXT_HEAD },
      ] }));
      await fixture.client.post('/api/v1/pull-request-reviews/scan', { repositoryId: repository.id });
      expect(await latestRun(fixture, (run) => run !== null, 8)).toMatchObject({ state: 'queued', chatId: null });
      const queued = await latestRun(fixture, (run) => run?.state === 'queued', 9);
      expect(queued?.state).toBe('queued');
      await fixture.client.post('/api/v1/pull-request-reviews/runs/stop', { runId: queued!.id });
      expect(await latestRun(fixture, () => true, 9)).toMatchObject({ id: queued!.id, state: 'stopped', chatId: null });
      expect(await latestRun(fixture, () => true)).toMatchObject({ id: running!.id, state: 'reviewing' });
      await writeFile(join(project, 'review-release'), 'ready');
      expect(await latestRun(fixture, (run) => run?.state === 'completed', 8)).toMatchObject({ state: 'completed' });
      expect(await readFile(join(project, 'review-starts'), 'utf8')).toBe('started\nstarted\n');
      expect(await latestRun(fixture, () => true, 9)).toMatchObject({ id: queued!.id, state: 'stopped', chatId: null });

      const listStarted = join(project, 'gh-list-started');
      await writeFile(listStarted, '');
      await writeFile(fixturePath, JSON.stringify({ label: 'synthetic-worker', holdListReply: true, pulls: [
        { number: 7, headRefOid: 'd'.repeat(40) },
      ] }));
      await fixture.client.post('/api/v1/pull-request-reviews/scan', { repositoryId: repository.id });
      try {
        await waitForFileText(listStarted, text => text === 'ready', AbortSignal.timeout(10_000));
        await fixture.client.delete('/api/v1/pull-request-reviews/repositories', { id: repository.id });
      } finally {
        await writeFile(join(project, 'gh-list-release'), 'ready');
      }
      const removed = await fixture.client.get<PullRequestReviewsSnapshot>('/api/v1/pull-request-reviews');
      expect(removed.repositories).toEqual([]);
      expect(removed.inbox).toEqual([]);
    }, {
      executionBackend, projectRoots: 'separate',
      resolveServerEnvironment: dirs => ({ PATH: `${join(dirs.root, 'gh-bin')}:${process.env.PATH}` }),
      prepareWorkspace: prepareGitHub,
    });
  }, 90_000);
}

for (const executionBackend of ['remote-controller-dials', 'remote-executor-dials'] as const) {
  test(`a review leaves needs-input only after its real Claude permission settles (${executionBackend})`, async () => {
    const environment = await startScriptedClaudeTestEnvironment();
    const toolUseId = 'toolu_synthetic_review_permission';
    const marker = 'review-permission-approved';
    environment.model.scriptTurn([claudeToolUse(toolUseId, 'Bash', { command: `touch ${marker}` })]);
    const continuation = environment.model.scriptHeldTurn([claudeText(`Reviewed commit: ${HEAD}`)]);
    try {
      await withIntegrationFixture(`review-permission-${executionBackend}`, async fixture => {
        const project = fixture.executionDirs.project;
        await initializeFixtureRepository(project);
        await writeFile(join(project, 'gh-fixture.json'), JSON.stringify({
          label: 'synthetic-worker', pulls: [{ number: 7, headRefOid: HEAD }],
        }));
        const connected = await fixture.client.post<PullRequestReviewMutationResponse>('/api/v1/pull-request-reviews/repositories', {
          target: {
            type: 'new-chat', executorId: fixture.client.executorId, agentId: 'claude', model: 'haiku', projectPath: project,
            apiProviderId: null, modelEndpointId: null, modelProtocol: null, permissionMode: 'default', thinkingMode: 'low',
            agentSettingsById: { claude: { ownerId: 'claude', schemaVersion: 1, values: {} } }, tags: [], preambleChoice: { mode: 'defaults' },
          },
          settings: { ...DEFAULT_PULL_REQUEST_REVIEW_SETTINGS, autoPost: false, prompt: 'Inspect the synthetic pull request.' },
        });
        await fixture.client.post('/api/v1/pull-request-reviews/runs', { repositoryId: connected.snapshot.repositories[0].id, number: 7 });
        const waiting = await latestRun(fixture, run => run?.state === 'needs-input');
        expect(waiting?.state).toBe('needs-input');
        expect(waiting?.chatId).toBeString();
        const chatId = waiting!.chatId!;
        const snapshot = await fixture.client.getChatSnapshot(chatId, 0);
        const permission = snapshot.transientFeed.rows.find(row => row.message.type === 'permission-request');
        expect(permission).toBeDefined();
        if (!permission) throw new Error('Needs-input review has no actionable permission.');
        const control = {
          serverInstanceId: snapshot.transientFeed.serverInstanceId, chatId, runId: permission.runId,
          permissionOccurrenceId: permission.permissionOccurrenceId,
        };
        expect(await fixture.client.sendPermissionDecision({
          clientRequestId: crypto.randomUUID(), chatId, permissionOccurrenceId: permission.permissionOccurrenceId,
          allow: true, alwaysAllow: false, control,
        })).toMatchObject({ status: 'accepted' });
        const request = await withTimeout(continuation.requested, 10_000, () => 'Claude did not receive the review permission decision');
        expect(request.body.messages).toEqual(expect.arrayContaining([expect.objectContaining({
          role: 'user', content: expect.arrayContaining([expect.objectContaining({
            type: 'tool_result', tool_use_id: toolUseId,
          })]),
        })]));
        expect(await latestRun(fixture, run => run?.state === 'reviewing')).toMatchObject({ id: waiting!.id, state: 'reviewing' });
        continuation.release();
        expect(await latestRun(fixture, run => run?.state === 'completed')).toMatchObject({
          id: waiting!.id, state: 'completed', reviewedSha: HEAD, post: { status: 'none' },
        });
        expect(await Bun.file(join(project, marker)).exists()).toBe(true);
        environment.model.assertSettled();
      }, {
        executionBackend, projectRoots: 'separate',
        serverEnvironment: environment.serverEnvironment,
        resolveServerEnvironment: dirs => ({ PATH: `${join(dirs.root, 'gh-bin')}:${process.env.PATH}` }),
        prepareWorkspace: prepareGitHub,
      });
    } finally {
      continuation.release();
      environment.dispose();
    }
  }, 90_000);
}
