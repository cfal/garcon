import type { ApiProviderCatalogEntry } from '../../contract/api-providers.js';
import { admission, enableAgentScripts, waitForScriptOutcome } from './agent-scripts.js';
import type { AgentRunFinishedMessage, ChatMessagesMessage } from '../../contract/ws-events.js';
import { messagesOfType } from './chat-assertions.js';
import type { IntegrationFixture } from './integration-fixture.js';
import { INTEGRATION_OPENAI_API_KEY } from './openai-test-contract.js';

export const COMPACTION_MODEL = 'synthetic-startup-summary';
export const CHILD_TASK = 'Perform the synthetic delegated task.';

export async function prepareDelegatedHistory(fixture: IntegrationFixture): Promise<string> {
  await enableAgentScripts(fixture, { start_chat: 'allow', copy_history: 'allow' });
  const agent = fixture.directAgents.openAi;
  const chatId = fixture.newChatId();
  for (let index = 0; index < 9; index++) {
    const input = { chatId, content: `Synthetic history ${index}: ${'界'.repeat(8_000)}`, agent };
    const accepted = index === 0
      ? await fixture.client.startDirectChat({ ...input, projectPath: fixture.dirs.project })
      : await fixture.client.runDirectChat(input);
    await fixture.client.waitForTurnTerminal(chatId, accepted.turnId);
  }
  const provider = await fixture.client.post<ApiProviderCatalogEntry>('/api/v1/api-providers', {
    templateId: 'custom', label: 'Synthetic startup compaction', endpoint: {
      protocol: 'openai-compatible', baseUrl: `${fixture.fakeProviders.openAi.baseUrl}/v1`,
      apiKey: INTEGRATION_OPENAI_API_KEY, capabilities: { chatCompletions: true, responses: false },
      defaultModel: COMPACTION_MODEL, models: [{ value: COMPACTION_MODEL, label: 'Synthetic summary' }],
      supportsImages: false, modelDiscovery: 'none',
    },
  });
  await fixture.client.updateSettings({ ui: { agentSwitchCompaction: {
    enabled: true, contextWindowTokens: 200_000, agentId: agent.agentId, model: COMPACTION_MODEL,
    apiProviderId: provider.id, modelEndpointId: provider.endpoints[0]!.id,
    modelProtocol: 'openai-compatible', thinkingMode: 'none',
  } } });
  return chatId;
}

export async function requestSnapshotChild(
  fixture: IntegrationFixture, parent: string, options: { holdAcknowledgment?: true } = {},
) {
  const prompt = 'Start the synthetic investigation.';
  const held = fixture.fakeProviders.openAi.holdNext({ lastUserText: prompt });
  try {
    const cursor = fixture.client.markEvents();
    const accepted = await fixture.client.runDirectChat({ chatId: parent, content: prompt, agent: fixture.directAgents.openAi });
    if (!accepted.turnId) throw new Error('The snapshot request was accepted without a turn id');
    const source = await held.received;
    const acknowledgment = options.holdAcknowledgment
      ? fixture.fakeProviders.openAi.holdNext({ model: source.body.model })
      : undefined;
    held.releaseText(`<garcon-script>return start_chat("${CHILD_TASK}", ref="startup", notify=True, copy_history=True, title="Synthetic investigation")</garcon-script>`);
    return { cursor, turnId: accepted.turnId, acknowledgment };
  } finally {
    held.releaseEcho();
  }
}

export async function waitForStartOutcome(
  fixture: IntegrationFixture, parent: string, status: 'accepted' | 'completed' | 'failed' | 'interrupted', cursor: number,
) {
  if (status === 'accepted') {
    const notice = await waitForScriptOutcome(fixture, parent, cursor);
    const request = await fixture.fakeProviders.openAi.waitForRequest({ matchesLastUserText: text => text.startsWith('<garcon-script-result>') });
    const accepted = admission(request.lastUserText, 'startup');
    if (notice.status !== 'ok' || notice.requestViewId !== accepted.requestViewId || notice.requestOrdinal !== accepted.requestOrdinal) {
      throw new Error('Mismatched child admission notice');
    }
    return { ...accepted, status };
  }
  let code: string | undefined;
  if (status === 'interrupted') code = 'CHILD_INTERRUPTED';
  else if (status === 'failed') code = 'CARRYOVER_COMPACTION_FAILED';
  const event = await fixture.client.waitForEvent(
    (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === parent
      && event.messages.some(({ message }) => message.type === 'transcript-notice' && message.title === 'Garcon Script child'
        && message.detail?.type === 'script-outcome' && message.detail.code === code),
    `delegated startup ${status}`, { afterIndex: cursor },
  );
  const detail = messagesOfType(event.messages, 'transcript-notice').find(message => message.title === 'Garcon Script child')?.detail;
  if (detail?.type !== 'script-outcome' || detail.status !== (code ? 'error' : 'ok')) throw new Error('Missing child outcome');
  return detail;
}

export async function waitForParentTurnsFinished(
  fixture: IntegrationFixture, parent: string, requestTurnId: string, cursor: number, count: number,
): Promise<AgentRunFinishedMessage[]> {
  return await fixture.client.waitForEventCount(
    (event): event is AgentRunFinishedMessage => event.type === 'agent-run-finished'
      && event.chatId === parent && event.turnId !== requestTurnId,
    count, `parent turns after the request (${count})`, { afterIndex: cursor },
  );
}

export async function startupPhases(fixture: IntegrationFixture, chatId: string) {
  return messagesOfType((await fixture.client.getMessages(chatId, { limit: 200 })).messages, 'transcript-notice')
    .flatMap((message) => message.detail?.type === 'agent-start-progress' ? [message.detail.phase] : []);
}
