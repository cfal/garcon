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

export function instantSource(name: string): string {
  return `async def run(wf, inputs):
    return "synthetic"
workflow(name=${JSON.stringify(name)}, run=run)
`;
}

function agentSource(integration: IntegrationFixture, name: string, prompt: string): string {
  const { agentId, provider } = integration.directAgents.openAi;
  const model = [
    `executor_id=${JSON.stringify(integration.client.executorId)}`,
    `agent_id=${JSON.stringify(agentId)}`,
    `model=${JSON.stringify(provider.model)}`,
    `provider_id=${JSON.stringify(provider.providerId)}`,
    `endpoint_id=${JSON.stringify(provider.endpointId)}`,
  ].join(', ');
  return `async def run(wf, inputs):
    return (await wf.start_chat_blocking(${JSON.stringify(prompt)}, name="write", model=create_model_spec(${model})))["text"]
workflow(name=${JSON.stringify(name)}, run=run)
`;
}

export async function launchWorkflow(
  integration: IntegrationFixture,
  source: WorkflowLaunchSource,
  inputs: Record<string, string> = {},
  maxLaunches = 1,
  agentId = 'shell',
): Promise<WorkflowRun> {
  return startWorkflowWithoutBypass(integration.client, {
    source,
    inputs,
    budget: { maxLaunches },
    target: {
      executorId: integration.client.executorId,
      projectPath: integration.executionDirs.project,
      agentId,
    },
  });
}

export async function launchInstantRun(integration: IntegrationFixture, name: string): Promise<WorkflowRun> {
  const source = await saveWorkflowSource(
    integration.client,
    singleFileWorkflowBundle(instantSource(name)),
    name,
  );
  const run = await launchWorkflow(integration, source);
  await waitForRunDetail(integration, run.runId, (detail) => detail.run.status === 'completed');
  return run;
}

export async function launchAgentRun(
  integration: IntegrationFixture,
  name: string,
  prompt: string,
): Promise<{ run: WorkflowRun; chatId: string }> {
  const source = await saveWorkflowSource(
    integration.client,
    singleFileWorkflowBundle(agentSource(integration, name, prompt)),
    name,
  );
  const run = await launchWorkflow(integration, source, {}, 1, integration.directAgents.openAi.agentId);
  const detail = await waitForRunDetail(
    integration,
    run.runId,
    (candidate) => candidate.run.status === 'completed',
  );
  const chatId = detail.trace
    .flatMap((operation) => operation.attempts)
    .find((attempt) => attempt.chatId)?.chatId;
  if (!chatId) throw new Error(`Workflow run ${name} has no confirmed chat.`);
  return { run, chatId };
}

export async function seedChat(integration: IntegrationFixture, title: string): Promise<string> {
  const chatId = integration.newChatId();
  const started = await integration.client.startDirectChat({
    chatId,
    content: `Synthetic content for ${title}`,
    projectPath: integration.executionDirs.project,
    agent: integration.directAgents.openAi,
  });
  await integration.client.waitForTurnTerminal(chatId, started.turnId);
  await integration.client.updateSessionName(chatId, title);
  return chatId;
}
