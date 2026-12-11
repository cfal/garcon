import type { WorkflowRunDetail } from '../../contract/workflow-types.js';
import type { IntegrationFixture } from './integration-fixture.js';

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
