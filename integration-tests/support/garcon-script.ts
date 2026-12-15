import { expect } from 'bun:test';
import type {
  ChatScriptPolicySnapshot, ExecutorScriptPolicySnapshot, ScriptDefaults, WorkspaceScriptPolicySnapshot,
} from '../../contract/script-permissions.js';
import { withTimeout } from './deferred.js';
import type { IntegrationFixture } from './integration-fixture.js';

export async function allowWorkspaceReads({ client }: IntegrationFixture) {
  const scriptLimits = { allowWorkspaceReads: true };
  if (client.executorId === 'local') {
    const route = '/api/v1/script-permissions/workspace';
    const { policyRevision, scriptsEnabled, scriptDefaults, cliDefaults } = await client.get<WorkspaceScriptPolicySnapshot>(route);
    await client.put(route, { policyRevision, scriptsEnabled, scriptDefaults, cliDefaults, localScriptLimits: scriptLimits });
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

interface ScriptTurn {
  source: string;
  content: string;
  missingRequest?: string;
  missingResult: string;
  malformedResult: string;
  acknowledgement?: string;
  pending?: (() => Promise<void>) | undefined;
}

export function directScriptRunner(fixture: IntegrationFixture, chatId: string) {
  const { client, fakeProviders: { openAi } } = fixture;
  let sequence = 0;
  return async (turnFor: (sequence: number) => ScriptTurn) => {
    const {
      source, content, missingRequest, missingResult, malformedResult,
      acknowledgement = 'Synthetic result acknowledged.', pending,
    } = turnFor(++sequence);
    const initial = openAi.holdNext({ lastUserText: content });
    const reply = openAi.holdNext({ matchesLastUserText: text => text.startsWith('<garcon-script-result>') });
    const input = { chatId, content, projectPath: fixture.executionDirs.project, agent: fixture.directAgents.openAi };
    const turn = sequence === 1 ? await client.startDirectChat(input) : await client.runDirectChat(input);
    if (missingRequest) {
      await withTimeout(initial.received, 15_000, () => missingRequest);
    } else {
      await initial.received;
    }
    expect(initial.releaseText(`<garcon-script>\n${source}\n</garcon-script>`)).toBe(true);
    expect((await client.waitForTurnTerminal(chatId, turn.turnId)).type).toBe('agent-run-finished');
    await pending?.();
    const received = await withTimeout(reply.received, 15_000, () => missingResult);
    const cursor = client.markEvents();
    expect(reply.releaseText(acknowledgement)).toBe(true);
    expect((await client.waitForTurnTerminal(chatId, undefined, { afterIndex: cursor })).type).toBe('agent-run-finished');
    const match = /<garcon-script-result>\s*(\{[^\n]*\})\s*<\/garcon-script-result>/u.exec(received.lastUserText);
    if (!match) throw new Error(malformedResult);
    return JSON.parse(match[1]) as Record<string, unknown>;
  };
}
