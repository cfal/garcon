import type { ExecutionGitService } from '@garcon/server-agent-interface';
import type { GitOperationDiagnostics } from '../../../../../common/git-diagnostics.js';
import type { GitMethod } from '../../../../../common/git.js';
import type { AgentRegistryServiceContract } from '../../../../legacy/server/controller/agents/registry.js';
import { invokeRawRouteHandler } from '../../../../legacy/server/controller/lib/http-route.ts';
import createGitRoutes from '../../../../legacy/server/controller/routes/git.ts';
import type { SettingsStore } from '../../../../legacy/server/controller/settings/store.js';

const revision = { kind: 'revision', revision: 'HEAD' };
const expected = { ...revision, hash: 'a'.repeat(40) };
const cases = {
  'history-commits': { path: 'history/commits', method: 'getHistoryCommits' },
  'history-commit-snapshot': { path: 'history/commit/snapshot', method: 'getCommitSnapshot', body: { commit: 'HEAD' } },
  'workbench-snapshot': { path: 'workbench/snapshot', method: 'getWorkbenchSnapshot', body: { mode: 'working' } },
  'working-tree-fingerprint': { path: 'working-tree/fingerprint', method: 'getWorkingTreeFingerprint' },
  'quick-summary': { path: 'quick-summary', method: 'getQuickSummary' },
  'comparison-snapshot': {
    path: 'comparisons/snapshot', method: 'getComparisonSnapshot', body: { from: revision, to: revision, mode: 'direct' },
  },
  'comparison-freshness': {
    path: 'comparisons/freshness', method: 'getComparisonFreshness', body: { from: expected, to: expected },
  },
  'review-document-files': {
    path: 'review-documents/files', method: 'getReviewDocumentFileBodies',
    body: { document: { executorId: 'local', instanceId: 'fixture', documentId: 'fixture' }, files: ['file.txt'], purpose: 'visible' },
  },
} satisfies Record<string, { path: string; method: GitMethod; body?: Record<string, unknown> }>;

const label = process.argv[2] as keyof typeof cases;
const fixture = cases[label];
if (!fixture) throw new Error(`Unknown Git route oracle case: ${label}`);
const input = JSON.parse(process.argv[3]!) as {
  result: Record<string, unknown>;
  diagnostics: GitOperationDiagnostics;
};

let now = 0;
Object.defineProperty(performance, 'now', { value: () => now });
const service = {
  [fixture.method]: async () => {
    now += 7;
    return { ...input.result, diagnostics: input.diagnostics };
  },
} as ExecutionGitService;
const records: unknown[][] = [];
console.debug = (...args) => { records.push(args); };

const routes = createGitRoutes({} as AgentRegistryServiceContract, {} as SettingsStore, async () => service);
const url = new URL(`http://localhost/api/v1/git/${fixture.path}`);
const handler = routes[url.pathname]?.POST;
if (!handler) throw new Error(`Git route is not mounted: ${url.pathname}`);
const request = new Request(url, {
  method: 'POST',
  headers: { 'content-type': 'application/json' },
  body: JSON.stringify({ project: '/private/\u00e9-project', ...('body' in fixture ? fixture.body : {}) }),
});
const response = await invokeRawRouteHandler(handler, request, undefined, { principal: null });
const body = await response.json();
if (!response.ok || records.length !== 1) {
  throw new Error(`Expected one route diagnostic for ${label}: ${JSON.stringify({ status: response.status, body, records })}`);
}
const [scope, labelText, record] = records[0]!;
console.log(JSON.stringify({ scope, label: labelText, record, timing: response.headers.get('server-timing'), body }));
