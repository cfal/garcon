import { scriptPreset } from '../../contract/script-permissions.js';
import { WORKFLOW_SEMANTICS } from '../../contract/workflow-types.js';
import type {
  WorkflowBundle, WorkflowControllerActions, WorkflowDefinition, WorkflowLaunchSource, WorkflowPublishRequest, WorkflowPreviewRequest,
  WorkflowPreviewResponse, WorkflowRun, WorkflowRunDetail, WorkflowRunResponse, WorkflowSidebarRun, WorkflowStartRequest,
} from '../../contract/workflow-types.js';
import { setExecutorScriptRules } from './garcon-script.js';
import type { IntegrationFixture } from './integration-fixture.js';

export const workspaceControllerActions: WorkflowControllerActions = {
  scope: 'workspace',
  capabilities: [
    'listChats', 'captureCheckpoint', 'searchTranscripts', 'readChat',
    'resumeAgent', 'stopAgent', 'ticketRead', 'ticketWrite', 'schedulePrompt',
  ],
};

export function singleFileWorkflowBundle(source: string): WorkflowBundle {
  return {
    entry: 'main.py', semanticsVersion: WORKFLOW_SEMANTICS, files: { 'main.py': source },
  };
}

export async function saveWorkflowSource(
  client: IntegrationFixture['client'],
  bundle: WorkflowBundle,
  name = 'Synthetic workflow',
): Promise<WorkflowLaunchSource> {
  const { definitionId, revision } = await client.post<WorkflowDefinition>('/api/v1/workflows/definitions/publish', {
    definitionId: crypto.randomUUID(), requestId: crypto.randomUUID(), name, bundle,
  } satisfies WorkflowPublishRequest);
  return { published: { definitionId, revision } };
}

export async function disableExecutorScripts(fixture: IntegrationFixture): Promise<void> {
  await setExecutorScriptRules(fixture, scriptPreset('off'));
}

export async function startWorkflowWithoutBypass(
  client: IntegrationFixture['client'],
  intent: WorkflowPreviewRequest,
): Promise<WorkflowRun> {
  const { previewDigest } = await client.post<WorkflowPreviewResponse>('/api/v1/workflows/preview', intent);
  const { run } = await client.post<WorkflowRunResponse>('/api/v1/workflows/runs', {
    ...intent, previewDigest, confirmBypass: false, requestId: crypto.randomUUID(),
  } satisfies WorkflowStartRequest);
  return run;
}

export async function sidebarRun(
  client: IntegrationFixture['client'],
  runId: string,
): Promise<WorkflowSidebarRun> {
  const run = (await client.listChats()).workflowRuns.find(item => item.runId === runId);
  if (!run) throw new Error(`Workflow run ${runId} is missing from the chat list.`);
  return run;
}

export async function waitForRunDetail(
  fixture: IntegrationFixture,
  runId: string,
  accept: (detail: WorkflowRunDetail) => boolean,
): Promise<WorkflowRunDetail> {
  const deadline = performance.now() + 30_000;
  for (;;) {
    const detail = await fixture.client.get<WorkflowRunDetail>(
      `/api/v1/workflows/runs/detail?runId=${encodeURIComponent(runId)}`,
    );
    if (accept(detail)) return detail;
    if (performance.now() >= deadline) {
      const trace = detail.trace.slice(-8).map(op => ({
        kind: op.kind, status: op.status, attempts: op.attempts.length,
        delivery: op.receipt?.delivery, turnStatus: op.turn?.status,
      }));
      throw new Error(`Workflow did not reach the expected state: ${detail.run.status} at revision ${detail.run.journalVersion}, recent operations ${JSON.stringify(trace)}`);
    }
    await Bun.sleep(50);
  }
}
