import { describe, expect, it, mock } from 'bun:test';
import {
  SCHEDULED_PROMPT_CHAT_ID_TOKEN,
  SCHEDULED_PROMPT_MAX_LENGTH,
} from '../../../../../../common/scheduled-prompts.ts';
import { ScheduledPromptDispatcher } from '../dispatcher.ts';

const CREATED_CHAT_ID = '1783725900000000';
const OTHER_CHAT_ID = '1783725900000001';
const AGENT_SETTINGS_BY_ID = {
  claude: {
    ownerId: 'claude',
    schemaVersion: 1,
    values: { claudeThinkingMode: 'auto' },
  },
  amp: {
    ownerId: 'amp',
    schemaVersion: 1,
    values: { ampAgentMode: 'smart' },
  },
};

function prompt(target, text = 'Review the current work') {
  return {
    id: 'prompt-a',
    schedule: { type: 'once', nextRunAt: '2030-01-01T09:00:00.000Z' },
    target: target.type === 'new-chat'
      ? { preambleChoice: { mode: 'defaults' }, ...target }
      : target,
    prompt: text,
    createdAt: '2029-01-01T00:00:00.000Z',
    updatedAt: '2029-01-01T00:00:00.000Z',
  };
}

describe('scheduled prompt dispatcher', () => {
  it('forwards the saved selection without substituting a live mode', async () => {
    const expectedSelection = { agentId: 'synthetic-literal', agentOwnershipEpoch: 'synthetic-epoch', model: 'notes' };
    const submitScheduledExistingChat = mock(async input => ({ type: 'sent', chatId: input.chatId }));
    const dispatcher = new ScheduledPromptDispatcher({ chatIds: { allocate: () => CREATED_CHAT_ID },
      commands: { submitScheduledExistingChat, async submitScheduledStart() { throw new Error('unexpected'); } } });
    await dispatcher.dispatch(prompt({ type: 'existing-chat', chatId: CREATED_CHAT_ID, busyBehavior: 'skip', expectedSelection }),
      '2030-01-01T09:00:00.000Z');
    expect(submitScheduledExistingChat.mock.calls[0][0].expectedSelection).toEqual(expectedSelection);
  });
  it('renders body and title with one dispatch instant and never sends the task name', async () => {
    const originalTimezone = process.env.TZ;
    try {
      process.env.TZ = 'America/Los_Angeles';
      const now = mock(() => new Date('2030-01-02T00:30:00Z'));
      const submitScheduledStart = mock(async input => ({ chatId: input.chatId }));
      const dispatcher = new ScheduledPromptDispatcher({ now, chatIds: { allocate: () => CREATED_CHAT_ID },
        commands: { submitScheduledStart, async submitScheduledExistingChat() { throw new Error('unexpected'); } } });
      const template = '{{chat_id}} {{current_date}} {{current_date_local}}';
      const scheduled = { ...prompt({ type: 'new-chat', chatTitleTemplate: template }, template), name: 'Private list label' };
      await dispatcher.dispatch(scheduled, '2030-01-01T23:59:00.000Z');
      expect(now).toHaveBeenCalledTimes(1);
      expect(submitScheduledStart.mock.calls[0][0]).toMatchObject({
        title: `${CREATED_CHAT_ID} 2030-01-02 2030-01-01`,
        command: `${CREATED_CHAT_ID} 2030-01-02 2030-01-01`,
      });
      expect(JSON.stringify(submitScheduledStart.mock.calls)).not.toContain(scheduled.name);
      scheduled.target.chatTitleTemplate = 'a'.repeat(4081) + '{{chat_id}}';
      await expect(dispatcher.dispatch(scheduled, '2030-01-02T00:00:00.000Z')).rejects.toThrow();
      expect(submitScheduledStart).toHaveBeenCalledTimes(1);
    } finally {
      if (originalTimezone === undefined) delete process.env.TZ;
      else process.env.TZ = originalTimezone;
    }
  });
  it('captures dates once per actual dispatch while keeping occurrence identity stable', async () => {
    const originalTimezone = process.env.TZ;
    try {
      process.env.TZ = 'America/Los_Angeles';
      const instants = ['2030-01-02T00:30:00Z', '2030-01-03T00:30:00Z'];
      const now = mock(() => new Date(instants.shift()));
      const submitScheduledExistingChat = mock(async input => ({ type: 'queued', chatId: input.chatId }));
      const dispatcher = new ScheduledPromptDispatcher({
        now, chatIds: { allocate: () => CREATED_CHAT_ID },
        commands: { submitScheduledExistingChat, async submitScheduledStart() { throw new Error('unexpected'); } },
      });
      const scheduled = prompt({ type: 'existing-chat', chatId: CREATED_CHAT_ID, busyBehavior: 'queue' },
        '{{current_date}} / {{current_date_local}} / {{current_time}}');
      await dispatcher.dispatch(scheduled, '2030-01-01T23:59:00.000Z');
      await dispatcher.dispatch(scheduled, '2030-01-02T23:59:00.000Z');
      expect(now).toHaveBeenCalledTimes(2);
      expect(submitScheduledExistingChat.mock.calls[0][0]).toMatchObject({
        command: '2030-01-02 / 2030-01-01 / {{current_time}}',
        clientRequestId: 'scheduled:prompt-a:2030-01-01T23:59:00.000Z',
      });
      expect(submitScheduledExistingChat.mock.calls[1][0].command).toBe('2030-01-03 / 2030-01-02 / {{current_time}}');
    } finally {
      if (originalTimezone === undefined) delete process.env.TZ;
      else process.env.TZ = originalTimezone;
    }
  });

  it('expands chat IDs without trimming executable source', async () => {
    const submitScheduledExistingChat = mock(async input => ({ type: 'sent', chatId: input.chatId }));
    const dispatcher = new ScheduledPromptDispatcher({
      chatIds: { allocate: () => CREATED_CHAT_ID },
      commands: { submitScheduledExistingChat, async submitScheduledStart() { throw new Error('unexpected'); } },
    });
    const source = '/md printf "{{chat_id}} \\{{chat_id}}"  \n';
    const scheduled = prompt({ type: 'existing-chat', chatId: CREATED_CHAT_ID, busyBehavior: 'queue' }, source);
    await dispatcher.dispatch(scheduled, '2030-01-01T09:00:00.000Z');
    expect(submitScheduledExistingChat.mock.calls[0][0]).toMatchObject({ command: `/md printf "${CREATED_CHAT_ID} {{chat_id}}"  \n` });
  });

  it('forwards complete new-chat configuration through chat commands', async () => {
    const calls = [];
    const allocate = mock(() => CREATED_CHAT_ID);
    const dispatcher = new ScheduledPromptDispatcher({
      chatIds: { allocate },
      commands: {
        async submitScheduledStart(input) {
          calls.push(input);
          return { chatId: CREATED_CHAT_ID };
        },
        async submitScheduledExistingChat() {
          throw new Error('unexpected');
        },
      },
    });
    const target = {
      type: 'new-chat',
      agentId: 'codex',
      projectPath: '/workspace/project',
      model: 'gpt-5',
      apiProviderId: null,
      modelEndpointId: null,
      modelProtocol: null,
      permissionMode: 'acceptEdits',
      thinkingMode: 'high',
      agentSettingsById: AGENT_SETTINGS_BY_ID,
      tags: ['qa', 'review-needed'],
      preambleChoice: {
        mode: 'explicit',
        orderedPreambleIds: [
          '00000000-0000-4000-8000-000000000002',
          '00000000-0000-4000-8000-000000000001',
        ],
      },
    };

    const outcome = await dispatcher.dispatch(
      prompt(
        target,
        `Review ${SCHEDULED_PROMPT_CHAT_ID_TOKEN}; literal \\${SCHEDULED_PROMPT_CHAT_ID_TOKEN}; keep {{arguments}}`,
      ),
      '2030-01-01T09:00:00.000Z',
    );

    expect(calls).toHaveLength(1);
    expect(allocate).toHaveBeenCalledTimes(1);
    const { type: _type, preambleChoice: _preambleChoice, ...chatConfig } = target;
    expect(calls[0]).toMatchObject({
      ...chatConfig,
      chatId: CREATED_CHAT_ID,
      command: `Review ${CREATED_CHAT_ID}; literal ${SCHEDULED_PROMPT_CHAT_ID_TOKEN}; keep {{arguments}}`,
    });
    expect(calls[0].clientRequestId).toBe('scheduled:prompt-a:2030-01-01T09:00:00.000Z');
    expect(calls[0].clientMessageId).toBe('scheduled-message:prompt-a:2030-01-01T09:00:00.000Z');
    expect(calls[0].tags).toEqual(['qa', 'review-needed']);
    expect(calls[0].orderedPreambleIds).toEqual(target.preambleChoice.orderedPreambleIds);
    expect(calls[0]).not.toHaveProperty('images');
    expect(calls[0]).not.toHaveProperty('title');
    expect(outcome).toMatchObject({ outcome: 'created-chat', chatId: CREATED_CHAT_ID });
    expect(outcome.message).toContain(CREATED_CHAT_ID);
    expect(outcome.message).not.toContain('Review');
  });

  it('fails when the command service does not return the allocated chat ID', async () => {
    const target = {
      type: 'new-chat',
      agentId: 'codex',
      projectPath: '/workspace/project',
      model: 'gpt-5',
      apiProviderId: null,
      modelEndpointId: null,
      modelProtocol: null,
      permissionMode: 'acceptEdits',
      thinkingMode: 'high',
      agentSettingsById: AGENT_SETTINGS_BY_ID,
      tags: [],
    };

    for (const result of [{}, { chatId: OTHER_CHAT_ID }]) {
      const dispatcher = new ScheduledPromptDispatcher({
        chatIds: { allocate: () => CREATED_CHAT_ID },
        commands: {
          async submitScheduledStart() {
            return result;
          },
          async submitScheduledExistingChat() {
            throw new Error('unexpected');
          },
        },
      });

      await expect(dispatcher.dispatch(prompt(target), '2030-01-01T09:00:00.000Z')).rejects.toThrow(
        'Scheduled chat start did not return the allocated chat ID',
      );
    }
  });

  it('reports queue, skip, and send outcomes for existing chats', async () => {
    for (const [type, expected] of [
      ['queued', 'queued for busy chat'],
      ['skipped-busy', 'skipped because chat'],
      ['sent', 'sent to chat'],
    ]) {
      const dispatcher = new ScheduledPromptDispatcher({
        chatIds: { allocate: () => CREATED_CHAT_ID },
        commands: {
          async submitScheduledStart() {
            throw new Error('unexpected');
          },
          async submitScheduledExistingChat(input) {
            expect(input.command).toBe(`Review in ${CREATED_CHAT_ID}`);
            return { type, chatId: '123', entryId: 'entry' };
          },
        },
      });
      const outcome = await dispatcher.dispatch(
        prompt(
          {
            type: 'existing-chat',
            chatId: CREATED_CHAT_ID,
            busyBehavior: 'queue',
          },
          `Review in ${SCHEDULED_PROMPT_CHAT_ID_TOKEN}`,
        ),
        '2030-01-01T09:00:00.000Z',
      );
      expect(outcome).toMatchObject({ outcome: type, chatId: '123' });
      expect(outcome.message).toContain(expected);
      expect(outcome.message).not.toContain('Review in');
      expect(outcome.message).not.toContain(SCHEDULED_PROMPT_CHAT_ID_TOKEN);
    }
  });

  it('reports the domain error for a persisted existing-chat ID that renders over the limit', async () => {
    const submitScheduledExistingChat = mock(() => {
      throw new Error('unexpected');
    });
    const dispatcher = new ScheduledPromptDispatcher({
      chatIds: { allocate: () => CREATED_CHAT_ID },
      commands: {
        async submitScheduledStart() {
          throw new Error('unexpected');
        },
        submitScheduledExistingChat,
      },
    });
    const exactForCanonicalId = `${'x'.repeat(SCHEDULED_PROMPT_MAX_LENGTH - CREATED_CHAT_ID.length)}${SCHEDULED_PROMPT_CHAT_ID_TOKEN}`;

    await expect(
      dispatcher.dispatch(
        prompt(
          {
            type: 'existing-chat',
            chatId: `${CREATED_CHAT_ID}0`,
            busyBehavior: 'queue',
          },
          exactForCanonicalId,
        ),
        '2030-01-01T09:00:00.000Z',
      ),
    ).rejects.toThrow('Scheduled prompt exceeds the maximum length after variable expansion');
    expect(submitScheduledExistingChat).not.toHaveBeenCalled();
  });

  it('leaves prompts without scheduled variables unchanged', async () => {
    const calls = [];
    const dispatcher = new ScheduledPromptDispatcher({
      chatIds: { allocate: () => CREATED_CHAT_ID },
      commands: {
        async submitScheduledStart(input) {
          calls.push(input);
          return { chatId: CREATED_CHAT_ID };
        },
        async submitScheduledExistingChat() {
          throw new Error('unexpected');
        },
      },
    });

    await dispatcher.dispatch(
      prompt({
        type: 'new-chat',
        agentId: 'codex',
        projectPath: '/workspace/project',
        model: 'gpt-5',
        apiProviderId: null,
        modelEndpointId: null,
        modelProtocol: null,
        permissionMode: 'default',
        thinkingMode: 'default',
        agentSettingsById: AGENT_SETTINGS_BY_ID,
        tags: [],
      }),
      '2030-01-01T09:00:00.000Z',
    );

    expect(calls[0].command).toBe('Review the current work');
    expect(calls[0]).not.toHaveProperty('orderedPreambleIds');
  });

  it('preserves an explicit empty preamble selection', async () => {
    const calls = [];
    const dispatcher = new ScheduledPromptDispatcher({
      chatIds: { allocate: () => CREATED_CHAT_ID },
      commands: {
        async submitScheduledStart(input) {
          calls.push(input);
          return { chatId: CREATED_CHAT_ID };
        },
        async submitScheduledExistingChat() {
          throw new Error('unexpected');
        },
      },
    });

    await dispatcher.dispatch(
      prompt({
        type: 'new-chat',
        agentId: 'codex',
        projectPath: '/workspace/project',
        model: 'gpt-5',
        apiProviderId: null,
        modelEndpointId: null,
        modelProtocol: null,
        permissionMode: 'default',
        thinkingMode: 'default',
        agentSettingsById: AGENT_SETTINGS_BY_ID,
        tags: [],
        preambleChoice: { mode: 'explicit', orderedPreambleIds: [] },
      }),
      '2030-01-01T09:00:00.000Z',
    );

    expect(calls[0].orderedPreambleIds).toEqual([]);
  });

  it('allocates and renders a fresh chat ID for each recurring occurrence', async () => {
    const allocatedIds = [CREATED_CHAT_ID, OTHER_CHAT_ID];
    const calls = [];
    const dispatcher = new ScheduledPromptDispatcher({
      chatIds: {
        allocate: mock(() => allocatedIds.shift()),
      },
      commands: {
        async submitScheduledStart(input) {
          calls.push(input);
          return { chatId: input.chatId };
        },
        async submitScheduledExistingChat() {
          throw new Error('unexpected');
        },
      },
    });
    const recurring = prompt(
      {
        type: 'new-chat',
        agentId: 'codex',
        projectPath: '/workspace/project',
        model: 'gpt-5',
        apiProviderId: null,
        modelEndpointId: null,
        modelProtocol: null,
        permissionMode: 'default',
        thinkingMode: 'default',
        agentSettingsById: AGENT_SETTINGS_BY_ID,
        tags: [],
      },
      `Review ${SCHEDULED_PROMPT_CHAT_ID_TOKEN}`,
    );
    recurring.schedule = {
      type: 'recurring',
      intervalMinutes: 1440,
      nextRunAt: '2030-01-01T09:00:00.000Z',
      endAt: null,
    };

    await dispatcher.dispatch(recurring, '2030-01-01T09:00:00.000Z');
    await dispatcher.dispatch(recurring, '2030-01-02T09:00:00.000Z');

    expect(calls.map(({ chatId, command }) => ({ chatId, command }))).toEqual([
      { chatId: CREATED_CHAT_ID, command: `Review ${CREATED_CHAT_ID}` },
      { chatId: OTHER_CHAT_ID, command: `Review ${OTHER_CHAT_ID}` },
    ]);
  });

  it('rejects an oversized rendered prompt before allocating or submitting', async () => {
    const allocate = mock(() => CREATED_CHAT_ID);
    const submitScheduledStart = mock(async () => ({ chatId: CREATED_CHAT_ID }));
    const dispatcher = new ScheduledPromptDispatcher({
      chatIds: { allocate },
      commands: {
        submitScheduledStart,
        async submitScheduledExistingChat() {
          throw new Error('unexpected');
        },
      },
    });
    const oversized = `${'x'.repeat(SCHEDULED_PROMPT_MAX_LENGTH - SCHEDULED_PROMPT_CHAT_ID_TOKEN.length)}${SCHEDULED_PROMPT_CHAT_ID_TOKEN}`;

    await expect(
      dispatcher.dispatch(
        prompt(
          {
            type: 'new-chat',
            agentId: 'codex',
            projectPath: '/workspace/project',
            model: 'gpt-5',
            apiProviderId: null,
            modelEndpointId: null,
            modelProtocol: null,
            permissionMode: 'default',
            thinkingMode: 'default',
            agentSettingsById: AGENT_SETTINGS_BY_ID,
            tags: [],
          },
          oversized,
        ),
        '2030-01-01T09:00:00.000Z',
      ),
    ).rejects.toThrow('Scheduled prompt exceeds the maximum length after variable expansion');
    expect(allocate).not.toHaveBeenCalled();
    expect(submitScheduledStart).not.toHaveBeenCalled();
  });
});
