import { Database } from 'bun:sqlite';
import { expect, test } from 'bun:test';
import { mkdirSync, rmSync } from 'node:fs';
import { join } from 'node:path';
import {
  WORKFLOW_SEMANTICS,
  type WorkflowDefinition, type WorkflowPreviewRequest, type WorkflowPreviewResponse,
  type WorkflowRun, type WorkflowRunDetail, type WorkflowRunResponse, type WorkflowStartRequest,
} from '../../../contract/workflow-types.js';
import { type IntegrationFixture, withIntegrationFixture } from '../../support/integration-fixture.js';

const base = '/api/v1/workflows';
const steps = 12;
const fixtureOptions = {
  projectRoots: 'separate',
  serverEnvironment: { GARCON_TERMINAL_SHELL: '/bin/sh' },
} as const;

const shellSource = `async def run(wf, inputs):
    last = ""
    for i in range(1, ${steps} + 1):
        last = (await wf.run_shell_blocking("printf step-ok", name="step"))["output"]
    return last
workflow(name="Vacuum backup shell steps", run=run)`;

async function publishShellDefinition(fixture: IntegrationFixture): Promise<WorkflowDefinition> {
  return fixture.client.post<WorkflowDefinition>(`${base}/definitions/publish`, {
    requestId: crypto.randomUUID(),
    definitionId: crypto.randomUUID(),
    name: 'Vacuum backup shell steps',
    bundle: {
      entry: 'main.py',
      semanticsVersion: WORKFLOW_SEMANTICS,
      files: {
        'main.py': shellSource,
        'padding.txt': 'synthetic padding '.repeat(35_000),
      },
    },
  });
}

async function launchShellRun(fixture: IntegrationFixture, definition: WorkflowDefinition): Promise<WorkflowRun> {
  const intent: WorkflowPreviewRequest = {
    source: { published: { definitionId: definition.definitionId, revision: definition.revision } },
    inputs: {},
    budget: { maxLaunches: steps },
    target: {
      executorId: fixture.client.executorId,
      projectPath: fixture.executionDirs.project,
      agentId: 'shell',
    },
  };
  const preview = await fixture.client.post<WorkflowPreviewResponse>(`${base}/preview`, intent);
  const { run } = await fixture.client.post<WorkflowRunResponse>(`${base}/runs`, {
    ...intent,
    requestId: crypto.randomUUID(),
    previewDigest: preview.previewDigest,
    confirmBypass: preview.requiresBypassConfirmation,
  } satisfies WorkflowStartRequest);
  return run;
}

test('a workflow of quick shell steps completes during repeated VACUUM INTO backups and the chat list keeps working', async () => {
  await withIntegrationFixture('workflow-vacuum-into', async fixture => {
    const definition = await publishShellDefinition(fixture);
    const backupDir = join(fixture.dirs.root, 'vacuum-copies');
    mkdirSync(backupDir, { recursive: true });
    const databasePath = join(fixture.dirs.workspace, 'workflows.sqlite');
    const copyPath = join(backupDir, 'workflows-copy.sqlite');
    const escapedCopyPath = copyPath.replaceAll("'", "''");
    let stop = false;
    let vacuumCopies = 0;
    let chatListReads = 0;
    let backgroundError: unknown;
    const recordBackgroundError = (error: unknown) => {
      if (backgroundError === undefined) backgroundError = error;
      stop = true;
    };

    const vacuumLoop = (async () => {
      const backup = new Database(databasePath, { readonly: true });
      backup.run('PRAGMA busy_timeout = 5000');
      try {
        while (!stop) {
          backup.run(`VACUUM INTO '${escapedCopyPath}'`);
          vacuumCopies += 1;
          rmSync(copyPath, { force: true });
          await Bun.sleep(1);
        }
      } finally {
        backup.close();
      }
    })().catch(recordBackgroundError);

    const chatListLoop = (async () => {
      while (!stop) {
        const list = await fixture.client.listChats();
        expect(Array.isArray(list.sessions)).toBe(true);
        expect(Array.isArray(list.sidebarOrder)).toBe(true);
        chatListReads += 1;
        await Bun.sleep(50);
      }
    })().catch(recordBackgroundError);

    try {
      const run = await launchShellRun(fixture, definition);
      const deadline = performance.now() + 45_000;
      let detail: WorkflowRunDetail | undefined;
      while (performance.now() < deadline && backgroundError === undefined) {
        detail = await fixture.client.get<WorkflowRunDetail>(
          `${base}/runs/detail?runId=${encodeURIComponent(run.runId)}`,
        );
        if (backgroundError !== undefined) throw backgroundError;
        if (detail.run.status === 'completed') break;
        expect(['running', 'awaiting-decision']).toContain(detail.run.status);
        await Bun.sleep(50);
      }
      if (backgroundError !== undefined) throw backgroundError;
      expect(detail?.run.status).toBe('completed');
      expect(detail?.trace).toHaveLength(steps);
      stop = true;
      await Promise.all([vacuumLoop, chatListLoop]);
      if (backgroundError !== undefined) throw backgroundError;
      expect(vacuumCopies).toBeGreaterThanOrEqual(5);
      expect(chatListReads).toBeGreaterThanOrEqual(1);
      const finalList = await fixture.client.listChats();
      expect(finalList.workflowRuns.find(item => item.runId === run.runId)?.status).toBe('completed');
      expect(finalList.sidebarOrder).toContain(run.runId);
    } finally {
      stop = true;
      await Promise.allSettled([vacuumLoop, chatListLoop]);
      rmSync(backupDir, { recursive: true, force: true });
    }
  }, fixtureOptions);
}, 90_000);
