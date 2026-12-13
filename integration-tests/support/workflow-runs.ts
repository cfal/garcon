import type {
  WorkflowBundle, WorkflowPreviewRequest, WorkflowPreviewResponse, WorkflowRun, WorkflowRunDetail,
  WorkflowRunResponse, WorkflowSemanticsVersion, WorkflowStartRequest,
} from '../../contract/workflow-types.js';
import type { IntegrationFixture } from './integration-fixture.js';

export function singleFileWorkflowBundle(source: string, semanticsVersion?: WorkflowSemanticsVersion): WorkflowBundle {
  return {
    entry: 'main.lua', files: { 'main.lua': source },
    ...(semanticsVersion === undefined ? {} : { semanticsVersion }),
  };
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
      throw new Error(`Workflow did not reach the expected state: ${detail.run.status} at revision ${detail.run.journalVersion}`);
    }
    await Bun.sleep(50);
  }
}
