import { expect } from 'bun:test';
import type { ScriptDefaults, WorkspaceScriptPolicySnapshot } from '../../contract/script-permissions.js';
import type { ChatMessagesMessage } from '../../contract/ws-events.js';
import { allowWorkspaceReads as enableWorkspaceReads } from './garcon-script.js';
import type { IntegrationFixture } from './integration-fixture.js';

export async function enableAgentScripts(
  fixture: IntegrationFixture,
  rules: ScriptDefaults = {},
  { allowWorkspaceReads = false } = {},
) {
  const { client } = fixture;
  const path = '/api/v1/script-permissions/workspace';
  const { masterEnabled, scriptPolicyConfigured, ...policy } = await client.get<WorkspaceScriptPolicySnapshot>(path);
  expect(masterEnabled).toBe(true);
  await client.put(path, {
    ...policy, scriptsEnabled: true, scriptDefaults: { ...policy.scriptDefaults, ...rules },
  });
  if (allowWorkspaceReads) await enableWorkspaceReads(fixture);
}

export function script(source: string) {
  return `<garcon-script>\n${source}\n</garcon-script>`;
}

export function sendMessageScript(targetChatId: string, body: string) {
  return `<garcon-script>send_message("${targetChatId}", ${JSON.stringify(body)}, hide_sender=False)</garcon-script>`;
}

export function scriptResult(input: string) {
  const match = /<garcon-script-result>\s*(\{[^\n]*\})\s*<\/garcon-script-result>/u.exec(input);
  if (!match) throw new Error('Missing script receipt');
  return JSON.parse(match[1]) as {
    requestViewId: string;
    requestOrdinal: number;
    status: string;
    effects: Record<string, unknown>[];
    value?: unknown;
    error?: { code: string };
  };
}

export function childResult(input: string) {
  const match = /<garcon-child-result>\s*(\{[^\n]*\})\s*<\/garcon-child-result>/u.exec(input);
  if (!match) throw new Error('Missing script child notification');
  return JSON.parse(match[1]) as Record<string, unknown>;
}

export function admission(input: string, ref: string, kind = 'start_chat') {
  const result = scriptResult(input);
  expect(result).toMatchObject({ status: 'ok', effects: [{ kind, ref, status: 'accepted', callIndex: 0 }] });
  const { chatId, turnId } = result.effects[0]!;
  if (typeof chatId !== 'string' || typeof turnId !== 'string') throw new Error('Missing delegated turn');
  expect(result.value).toMatchObject({ chat_id: chatId, turn_id: turnId });
  return { chatId, turnId, ref, kind, callIndex: 0, requestViewId: result.requestViewId, requestOrdinal: result.requestOrdinal };
}

export async function waitForScriptOutcome({ client }: IntegrationFixture, chatId: string, afterIndex: number) {
  const event = await client.waitForEvent(
    (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === chatId
      && event.messages.some(({ message }) => message.type === 'transcript-notice' && message.detail?.type === 'script-outcome'),
    'script outcome', { afterIndex },
  );
  const notice = event.messages.find(({ message }) => message.type === 'transcript-notice' && message.detail?.type === 'script-outcome');
  if (notice?.message.type !== 'transcript-notice' || notice.message.detail?.type !== 'script-outcome') throw new Error('Missing outcome');
  return notice.message.detail;
}
