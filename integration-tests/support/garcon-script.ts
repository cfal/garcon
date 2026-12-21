import { expect } from 'bun:test';
import { writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type {
  ChatScriptPolicySnapshot, ExecutorScriptPolicySnapshot, ScriptDefaults, SetWorkspaceScriptPermissionsRequest,
  WorkspaceScriptPolicySnapshot,
} from '../../contract/script-permissions.js';
import { seedCurrentWorkspace } from './current-workspace.js';
import { withTimeout } from './deferred.js';
import type { IntegrationFixture } from './integration-fixture.js';

export function prepareScriptWorkspace(scriptDefaults: ScriptDefaults = {}, { allowWorkspaceReads = false } = {}) {
  return async ({ workspace }: { workspace: string }) => {
    await seedCurrentWorkspace(workspace);
    await writeFile(join(workspace, 'project-settings.json'), JSON.stringify({
      scriptPermissions: {
        scriptsEnabled: true, scriptDefaults, localScriptLimits: { allowWorkspaceReads },
        cliDefaults: { rules: {}, scope: 'this-executor' },
      },
    }));
  };
}

export function workspacePolicyRequest(snapshot: WorkspaceScriptPolicySnapshot): SetWorkspaceScriptPermissionsRequest {
  const { policyRevision, scriptsEnabled, scriptDefaults, localScriptLimits, cliDefaults } = snapshot;
  return { policyRevision, scriptsEnabled, scriptDefaults, localScriptLimits, cliDefaults };
}

export async function allowWorkspaceReads({ client }: IntegrationFixture) {
  const scriptLimits = { allowWorkspaceReads: true };
  if (client.executorId === 'local') {
    const route = '/api/v1/script-permissions/workspace';
    const snapshot = await client.get<WorkspaceScriptPolicySnapshot>(route);
    await client.put(route, { ...workspacePolicyRequest(snapshot), localScriptLimits: scriptLimits });
  } else {
    const route = `/api/v1/script-permissions/executors/${client.executorId}`;
    const { policyRevision, cliPermissions, allowExecutorManagement } = await client.get<ExecutorScriptPolicySnapshot>(route);
    await client.put(route, { policyRevision, cliPermissions, allowExecutorManagement, scriptLimits });
  }
}

export async function setChatScriptRules({ client }: IntegrationFixture, chatId: string, rules: ScriptDefaults) {
  const route = '/api/v1/chats/script-permissions';
  const { policyRevision, transcriptViewId, agentOwnershipEpoch } =
    await client.get<ChatScriptPolicySnapshot>(`${route}?chatId=${chatId}`);
  await client.put(route, {
    chatId, policyRevision, transcriptViewId, agentOwnershipEpoch, scriptPermissions: { mode: 'custom', rules },
  });
}

export function scriptKeywords(fields: Record<string, string | number | readonly string[]> = {}) {
  return Object.entries(fields).map(([name, value]) => `${name}=${JSON.stringify(value)}`).join(', ');
}

export function resultFromModelInput(input: string): Record<string, unknown> {
  const result = /<garcon-script-result>\s*(\{[^\n]*\})\s*<\/garcon-script-result>/u.exec(input);
  if (!result) throw new Error('The next model turn did not receive a script result');
  return JSON.parse(result[1]);
}

export async function waitForApproval(read: () => Promise<ChatScriptPolicySnapshot>) {
  const end = Date.now() + 10_000;
  do {
    const pending = (await read()).approval;
    if (pending) return pending;
    await Bun.sleep(25);
  } while (Date.now() < end);
  throw new Error('Missing approval for the synthetic operation');
}

type Held = ReturnType<IntegrationFixture['fakeProviders']['openAi']['holdNext']>;

export async function completeScript(fixture: IntegrationFixture, chatId: string, turnId: string | undefined, request: Held,
  source: string, pending?: () => Promise<void>) {
  const { client, fakeProviders: { openAi } } = fixture;
  if (!turnId) throw new Error('Missing turn ID for the script request');
  const result = openAi.holdNext({ matchesLastUserText: text => text.startsWith('<garcon-script-result>') });
  expect(request.releaseText(`<garcon-script>\n${source}\n</garcon-script>`)).toBe(true);
  expect((await client.waitForTurnTerminal(chatId, turnId)).type).toBe('agent-run-finished');
  await pending?.();
  const received = await withTimeout(result.received, 15_000, () => `Missing result for ${source}`);
  const cursor = client.markEvents();
  expect(result.releaseText('Synthetic result acknowledged.')).toBe(true);
  expect((await client.waitForTurnTerminal(chatId, undefined, { afterIndex: cursor })).type).toBe('agent-run-finished');
  return resultFromModelInput(received.lastUserText);
}

export function directScriptRunner(fixture: IntegrationFixture, chatId: string, label: string) {
  const { client, fakeProviders: { openAi } } = fixture;
  let sequence = 0;
  return async (source: string, pending?: () => Promise<void>) => {
    const content = `Synthetic ${label} ${++sequence}`;
    const request = openAi.holdNext({ lastUserText: content });
    const input = { chatId, content, projectPath: fixture.executionDirs.project, agent: fixture.directAgents.openAi };
    const turn = sequence === 1 ? await client.startDirectChat(input) : await client.runDirectChat(input);
    await withTimeout(request.received, 15_000, () => `Missing request for ${content}`);
    return completeScript(fixture, chatId, turn.turnId, request, source, pending);
  };
}
