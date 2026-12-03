import { DEFAULT_PULL_REQUEST_REVIEW_SETTINGS, type PullRequestReviewScan } from '../../../../common/pull-request-reviews.ts';
import { PullRequestReviewStore, type StoredRepository, type StoredRun } from '../../../legacy/server/controller/pull-request-reviews/store.ts';

const [operation, workspace] = process.argv.slice(2);
const at = '2026-01-01T00:00:00.000Z';
const sha = 'a'.repeat(40);
const store = new PullRequestReviewStore(workspace);
try {
  if (operation === 'seed') {
    const repository: StoredRepository = {
      id: 'repository-1',
      target: {
        type: 'new-chat', agentId: 'claude', projectPath: '/work/app', model: 'fixture-model', apiProviderId: null,
        modelEndpointId: null, modelProtocol: null, permissionMode: 'plan', thinkingMode: 'none',
        agentSettingsById: {}, tags: [], preambleChoice: { mode: 'defaults' },
      },
      settings: DEFAULT_PULL_REQUEST_REVIEW_SETTINGS,
      nameWithOwner: 'example/app', url: 'https://github.com/example/app', viewerLogin: 'viewer',
      createdAt: at, updatedAt: at,
    };
    const scan: PullRequestReviewScan = { status: 'ok', scannedAt: at, message: null };
    store.insertRepository(repository, scan, [{
      number: 7, title: 'Change', state: 'open', isDraft: false, author: 'author',
      headRefName: 'feature', baseRefName: 'main', additions: 10, deletions: 2, changedFiles: 1,
      createdAt: at, updatedAt: at, url: 'https://github.com/example/app/pull/7', reviewDecision: null,
      checksState: 'none', headRefOid: sha, isCrossRepository: false, authorAssociation: 'member',
      authorIsBot: false, authoredByViewer: false, labels: [], reviewRequest: null,
    }]);
    const run: StoredRun = {
      id: 'run-1', repositoryId: repository.id, number: 7, headSha: sha, state: 'queued', createdAt: at,
      title: 'Change', reviewedSha: null, trigger: 'auto', message: null, chatId: null, turnId: null,
      startedAt: null, finishedAt: null, post: { actor: null, status: 'none', commentUrl: null, postedAt: null, message: null },
      chatArchived: false,
    };
    store.insertRun(run);
  } else if (operation !== 'inspect') {
    throw new Error('Unexpected pull-request review harness operation');
  }
  console.log(JSON.stringify({
    revision: store.revision(),
    historyRevision: store.pullRunsRevision('repository-1', 7),
    runs: store.runsForPull('repository-1', 7).runs,
    review: store.getRun('run-1')?.review ?? null,
    pulls: store.pulls('repository-1').map((pull) => pull.number),
  }));
} finally {
  store.close();
}
