import { parseGarconScriptResultContent } from '../../contract/chat-types.js';
import { WORKFLOW_SEMANTICS, type WorkflowBundle } from '../../contract/workflow-types.js';
import { expect } from 'bun:test';
import { writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { cliPreset, scriptPreset, type ExecutorScope } from '../../contract/script-permissions.js';
import type {
  ChatScriptPolicySnapshot, ExecutorScriptPolicySnapshot, ScriptLimit, ScriptRules, SetWorkspaceScriptPermissionsRequest,
  WorkspaceScriptPolicySnapshot,
} from '../../contract/script-permissions.js';
import { seedCurrentWorkspace } from './current-workspace.js';
import { withTimeout } from './deferred.js';
import { isRecord } from '../../contract/json.js';
import { GarconApiError, httpFailureIdentity } from './garcon-client.js';
import type { IntegrationFixture } from './integration-fixture.js';

function scriptLimit(choice: ScriptLimit | ScriptRules, previous: ScriptLimit): ScriptLimit {
  if (typeof choice === 'string' || 'rules' in choice) return choice;
  const base = typeof previous === 'string' ? scriptPreset(previous) : previous.rules;
  return { rules: { ...base, ...choice } };
}

export function prepareScriptWorkspace(choice: ScriptLimit | ScriptRules = {}, scope: ExecutorScope = 'this-executor') {
  return async ({ workspace }: { workspace: string }) => {
    await seedCurrentWorkspace(workspace);
    const script = {
      scope,
      limit: scriptLimit(choice, { rules: {
        run_child_chats: 'allow', reply_parent: 'allow', fork_chat: 'allow', send_message: 'allow',
        read_tickets: 'allow', write_tickets: 'allow', archive_child_chat: 'ask', delete_child_chat: 'ask',
        schedules: 'ask',
      } }),
    };
    await writeFile(join(workspace, 'project-settings.json'), JSON.stringify({
      scriptPermissions: {
        localScript: script, initialScript: script,
        initialCli: { rules: cliPreset('off'), scope: 'this-executor' },
      },
    }));
  };
}

export function workspacePolicyRequest(snapshot: WorkspaceScriptPolicySnapshot): SetWorkspaceScriptPermissionsRequest {
  const { policyRevision, localScript, initialScript, initialCli } = snapshot;
  return { policyRevision, localScript, initialScript, initialCli };
}

export async function setExecutorScriptRules({ client }: Pick<IntegrationFixture, 'client'>, choice: ScriptLimit | ScriptRules, scope?: ExecutorScope) {
  if (client.executorId === 'local') {
    const route = '/api/v1/script-permissions/workspace';
    const snapshot = await client.get<WorkspaceScriptPolicySnapshot>(route);
    const previous = snapshot.localScript;
    const localScript = { scope: scope ?? previous.scope, limit: scriptLimit(choice, previous.limit) };
    await client.put(route, { ...workspacePolicyRequest(snapshot), localScript });
  } else {
    const route = `/api/v1/script-permissions/executors/${client.executorId}`;
    const { policyRevision, cliPermissions, allowExecutorManagement, script: previous } =
      await client.get<ExecutorScriptPolicySnapshot>(route);
    const script = { scope: scope ?? previous.scope, limit: scriptLimit(choice, previous.limit) };
    await client.put(route, { policyRevision, cliPermissions, allowExecutorManagement, script });
  }
}

export function scriptKeywords(fields: Record<string, string | number | readonly string[]> = {}) {
  return Object.entries(fields).map(([name, value]) => `${name}=${JSON.stringify(value)}`).join(', ');
}

export const SCRIPT_RESULTS = /<garcon-script-result([^>]*?)(?: \/>|>\s*([\s\S]*?)\s*<\/garcon-script-result>)/gu;

export function resultFromModelInput(input: string): Record<string, unknown> {
  const result = input.matchAll(SCRIPT_RESULTS).next().value;
  if (!result) throw new Error('The next model turn did not receive a script result');
  const [, attributes, body] = result;
  if (!attributes) return JSON.parse(body!);
  const fields = Object.fromEntries(Array.from(attributes.matchAll(/ ([\w-]+)="([^"]*)"/gu), match => [match[1]!, match[2]!]));
  const { status, code, phase, line } = fields;
  if (status === 'ok') return { status, value: body === undefined ? null : JSON.parse(body) };
  const message = body!.split('\nAlready done: ')[0]!.replaceAll('&lt;', '<').replaceAll('&gt;', '>').replaceAll('&amp;', '&');
  return {
    status,
    error: { code, phase, message, function: fields.function,
      ...(line && { line: Number(line) }),
      ...(fields['call-index'] && { callIndex: Number(fields['call-index']) }),
    },
    ...(fields['chat-data-status'] && { chatDataStatus: fields['chat-data-status'] }),
  };
}

export async function withScriptRow(client: IntegrationFixture['client'], chatId: string, result: Record<string, unknown>): Promise<Record<string, unknown>> {
  const { messages } = await client.getMessages(chatId, { limit: 200 });
  for (const { message } of messages.reverse()) {
    if (message.type !== 'tool-result') continue;
    const row = parseGarconScriptResultContent(message.content);
    if (!row) continue;
    const effects = row.effects ?? [];
    expect(result.status).toBe(row.status);
    expect(row.effectCount).toBe(effects.length);
    return { ...result, effects, requestViewId: row.requestViewId, requestOrdinal: row.requestOrdinal };
  }
  throw new Error('Missing interactive script result');
}

export function acceptedEffectTurnId(result: Record<string, unknown>): string {
  if (!Array.isArray(result.effects)) throw new Error('Missing accepted script effect');
  const effect = result.effects.find(item => isRecord(item) && item.status === 'accepted');
  if (!isRecord(effect) || typeof effect.turnId !== 'string' || !effect.turnId) {
    throw new Error('Missing turn ID in accepted script effect');
  }
  return effect.turnId;
}

export async function waitForApproval(read: () => Promise<ChatScriptPolicySnapshot>, timeoutMs = 10_000) {
  const end = Date.now() + timeoutMs;
  do {
    const pending = (await read()).approval;
    if (pending) return pending;
    await Bun.sleep(25);
  } while (Date.now() < end);
  throw new Error('Missing approval for the synthetic operation');
}

export function workflowDecision(
  client: IntegrationFixture['client'], chatId: string,
  inspect?: (approval: NonNullable<ChatScriptPolicySnapshot['approval']>) => void | Promise<void>,
  decision: 'allow-once' | 'allow-session' | 'deny' = 'allow-once',
) {
  return async () => {
    const route = '/api/v1/chats/script-permissions';
    const approval = await waitForApproval(() => client.get<ChatScriptPolicySnapshot>(`${route}?chatId=${chatId}`));
    await inspect?.(approval);
    await client.post(`${route}/decision`, { chatId, approvalId: approval.approvalId, decision });
  };
}

export function publishWorkflow(
  client: IntegrationFixture['client'], definitionId: string, name: string,
  files: WorkflowBundle['files'], expectedRevision?: number, runDefaults?: WorkflowBundle['runDefaults'],
) {
  return client.post('/api/v1/workflows/definitions/publish', {
    requestId: crypto.randomUUID(), definitionId, name, expectedRevision,
    bundle: { entry: 'main.py', semanticsVersion: WORKFLOW_SEMANTICS, files, runDefaults },
  });
}

type Held = ReturnType<IntegrationFixture['fakeProviders']['openAi']['holdNext']>;

export async function completeScript(fixture: IntegrationFixture, chatId: string, turnId: string | undefined, request: Held,
  source: string, pending?: () => Promise<void>) {
  const { client, fakeProviders: { openAi } } = fixture;
  if (!turnId) throw new Error('Missing turn ID for the script request');
  const result = openAi.holdNext({ matchesLastUserText: text => text.startsWith('<garcon-script-result') });
  expect(request.releaseText(`<garcon-script>\n${source}\n</garcon-script>`)).toBe(true);
  expect((await client.waitForTurnTerminal(chatId, turnId)).type).toBe('agent-run-finished');
  await pending?.();
  const received = await withTimeout(result.received, 15_000, () => `Missing result for ${source}`);
  const cursor = client.markEvents();
  expect(result.releaseText('Synthetic result acknowledged.')).toBe(true);
  expect((await client.waitForTurnTerminal(chatId, undefined, { afterIndex: cursor })).type).toBe('agent-run-finished');
  await client.waitForProcessing(chatId, false, { afterIndex: cursor });
  return withScriptRow(client, chatId, resultFromModelInput(received.lastUserText));
}

export async function runAfterScript(
  client: IntegrationFixture['client'],
  request: Parameters<typeof client.runChat>[0],
) {
  const cursor = client.markEvents();
  try {
    return await client.runChat(request);
  } catch (error) {
    if (!(error instanceof GarconApiError) || error.status !== 409
      || !isRecord(error.body) || error.body.retryable !== true
      || httpFailureIdentity(error.status, error.body)?.errorCode !== 'SESSION_BUSY') throw error;
    await client.waitForProcessing(request.chatId, false, { afterIndex: cursor });
    return client.runChat({ ...request, clientRequestId: crypto.randomUUID() });
  }
}

export function directScriptRunner(fixture: IntegrationFixture, chatId: string, label: string, orderedPreambleIds?: string[]) {
  const { client, fakeProviders: { openAi } } = fixture;
  let sequence = 0;
  return async (source: string, pending?: () => Promise<void>) => {
    const content = `Synthetic ${label} ${++sequence}`;
    const request = openAi.holdNext({ matchesLastUserText: text => text.endsWith(content) });
    const input = { chatId, content, projectPath: fixture.executionDirs.project, agent: fixture.directAgents.openAi };
    const turn = sequence === 1
      ? await client.startDirectChat({ ...input, orderedPreambleIds })
      : await runAfterScript(client, client.directRunRequest(input));
    await withTimeout(request.received, 15_000, () => `Missing request for ${content}`);
    return completeScript(fixture, chatId, turn.turnId, request, source, pending);
  };
}
