import { WORKFLOW_SEMANTICS } from '../../../contract/workflow-types.js';
import { expect, test } from 'bun:test';
import type { ChatScriptPolicySnapshot, SetChatScriptPermissionsRequest } from '../../../contract/script-permissions.js';
import type { WorkflowPreviewRequest, WorkflowPreviewResponse, WorkflowRunResponse } from '../../../contract/workflow-types.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';
import { waitForStableState } from '../../support/wait-for-stable-state.js';
import { waitForRunDetail } from '../../support/workflow-runs.js';

const body = 'Synthetic workflow schedule note.';
const serverEnvironment = { GARCON_WORKFLOW_LIVE: '1' };

async function seedShell(fixture: IntegrationFixture, model: 'notes' | 'sh') {
  const { client } = fixture;
  const chatId = fixture.newChatId();
  const started = await client.startChat({
    chatId, agentId: 'shell', model, projectPath: fixture.executionDirs.project,
    permissionMode: 'default', thinkingMode: 'none',
    agentSettings: { ownerId: 'shell', schemaVersion: 1, values: {} }, origin: 'interactive',
    clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(), command: 'true',
  });
  expect((await client.waitForTurnTerminal(chatId, started.turnId)).type).toBe('agent-run-finished');
  await client.waitForProcessing(chatId, false);
  const route = '/api/v1/chats/script-permissions';
  const { transcriptViewId, agentOwnershipEpoch, policyRevision } =
    await client.get<ChatScriptPolicySnapshot>(`${route}?chatId=${chatId}`);
  await client.put(route, {
    chatId, transcriptViewId, agentOwnershipEpoch, policyRevision, scriptPermissions: { mode: 'off' },
  } satisfies SetChatScriptPermissionsRequest);
  return chatId;
}

async function schedule(fixture: IntegrationFixture, recipient: string, slot: string) {
  const { client } = fixture;
  const intent: WorkflowPreviewRequest = {
    source: { draft: { bundle: {
      entry: 'main.py', semanticsVersion: WORKFLOW_SEMANTICS,
      files: { 'main.py': `async def run(wf, inputs):
    return await wf.schedule(inputs["recipient"], {"at": inputs["slot"], "busy": "skip", "body": "${body}"})
workflow(name="Synthetic schedule target", inputs={"recipient": "text","slot": "text"}, run=run)` },
    } } },
    inputs: { recipient, slot }, budget: { maxLaunches: 1 },
    target: { executorId: client.executorId, projectPath: fixture.executionDirs.project, agentId: 'shell' },
  };
  const path = '/api/v1/workflows';
  const { previewDigest } = await client.post<WorkflowPreviewResponse>(`${path}/preview`, intent);
  const { run } = await client.post<WorkflowRunResponse>(`${path}/runs`, {
    ...intent, previewDigest, confirmBypass: false, requestId: crypto.randomUUID(),
  });
  return waitForRunDetail(fixture, run.runId, detail => detail.run.status === 'completed' ||
    detail.trace.some(operation => operation.actionId === 'workspace:schedule' && operation.status === 'failed'));
}

test('a workflow cannot save a prompt for an existing literal command model', async () => {
  await withIntegrationFixture('workflow-refuses-command-schedule', async fixture => {
    const commandChat = await seedShell(fixture, 'sh');
    const slot = new Date(Math.ceil((Date.now() + 3_600_000) / 60_000) * 60_000).toISOString();
    const detail = await schedule(fixture, commandChat, slot);
    expect(detail.trace.find(operation => operation.actionId === 'workspace:schedule')?.status).toBe('failed');
    expect((await fixture.client.getScheduledPrompts()).prompts).toHaveLength(0);
  }, { serverEnvironment });
}, 60_000);

test('workflow prompt firing admits unchanged notes but never sends to a target switched to a command model', async () => {
  await withIntegrationFixture('workflow-refuses-drifted-command-schedule', async fixture => {
    const stayedNotes = await seedShell(fixture, 'notes');
    const changedToCommand = await seedShell(fixture, 'notes');
    const slot = new Date(Math.ceil((Date.now() + 30_000) / 60_000) * 60_000).toISOString();
    for (const chatId of [stayedNotes, changedToCommand]) {
      const detail = await schedule(fixture, chatId, slot);
      expect(detail.run.status).toBe('completed');
      expect(detail.result).toMatchObject({ next_run_at: slot, busy: 'skip' });
    }
    const { client } = fixture;
    const saved = (await client.getScheduledPrompts()).prompts;
    expect(saved).toHaveLength(2);
    expect(saved[0]?.target).toMatchObject({ type: 'existing-chat', chatId: stayedNotes });
    expect(saved[1]?.target).toMatchObject({ type: 'existing-chat', chatId: changedToCommand });
    await client.patch('/api/v1/chats/model', { chatId: changedToCommand, model: 'sh' });
    const afterIndex = client.markEvents();
    const after = await waitForStableState('both workflow prompt firings', () => client.getScheduledPrompts(),
      snapshot => saved.every(prompt => snapshot.runLog.some(entry => entry.scheduledPromptId === prompt.id)),
      { timeoutMs: 100_000, intervalMs: 750 });
    expect(after.runLog).toContainEqual(expect.objectContaining({ scheduledPromptId: saved[0]?.id, outcome: 'sent', chatId: stayedNotes }));
    expect(after.runLog).toContainEqual(expect.objectContaining({
      scheduledPromptId: saved[1]?.id, outcome: 'failed', chatId: null,
      message: expect.stringContaining('not a literal command mode'),
    }));
    expect((await client.waitForTurnTerminal(stayedNotes, undefined, { afterIndex })).type).toBe('agent-run-finished');
    const notes = await client.getMessages(stayedNotes);
    expect(notes.messages.some(row => row.message.type === 'user-message' && row.message.content.includes(body))).toBe(true);
    const history = await client.getMessages(changedToCommand);
    const inputs = history.messages.map(row => row.message).filter(message => message.type === 'user-message');
    expect(inputs.map(message => message.content)).toEqual(['true']);
  }, { serverEnvironment });
}, 135_000);
