import { describe, it, expect, beforeEach, mock } from 'bun:test';
import { generateChatTitleFromMessage, maybeGenerateChatTitle } from '../title-generator.js';

const runSingleQueryMock = mock(() => Promise.resolve('Test Chat Title'));
const getAgentAuthStatusMapMock = mock(() => Promise.resolve({
  claude: { authenticated: false },
  codex: { authenticated: false },
  opencode: { authenticated: false },
}));
const getAgentReadinessMapMock = mock(() => Promise.resolve({}));
const getAgentCatalogEntriesMock = mock(() => Promise.resolve([]));
const localGenerationInventoryMock = mock(() => new Map());
const getAgentCatalogEntryMock = mock(() => Promise.resolve(null));
const getModelsMock = mock(() => Promise.resolve([]));
const mockAgents = {
  runSingleQuery: runSingleQueryMock,
  getAgentAuthStatusMap: getAgentAuthStatusMapMock,
  getAgentReadinessMap: getAgentReadinessMapMock,
  getAgentCatalogEntries: getAgentCatalogEntriesMock,
  localGenerationInventory: localGenerationInventoryMock,
  getAgentCatalogEntry: getAgentCatalogEntryMock,
  getModels: getModelsMock,
};

const setSessionNameMock = mock(() => Promise.resolve(undefined));
const setSessionNameIfAbsentMock = mock(() => Promise.resolve(true));
const getChatNameMock = mock(() => null);
const getUiSettingsMock = mock(() => Promise.resolve({
  chatTitle: { enabled: true, agentId: 'claude', model: 'opus' },
}));
const mockSettings = {
  getUiSettings: getUiSettingsMock,
  getChatName: getChatNameMock,
  setSessionName: setSessionNameMock,
  setSessionNameIfAbsent: setSessionNameIfAbsentMock,
};
const recentTitleIcons = {
  getRecentIcons: () => [],
};

const allMocks = [
  runSingleQueryMock, setSessionNameMock, setSessionNameIfAbsentMock,
  getChatNameMock, getUiSettingsMock, getAgentAuthStatusMapMock,
  getAgentReadinessMapMock, getAgentCatalogEntriesMock, getModelsMock,
  localGenerationInventoryMock, getAgentCatalogEntryMock,
];

describe('maybeGenerateChatTitle', () => {
  beforeEach(() => {
    allMocks.forEach(m => m.mockClear());
    getUiSettingsMock.mockImplementation(() => Promise.resolve({
      chatTitle: { enabled: true, agentId: 'claude', model: 'opus' },
    }));
    getAgentAuthStatusMapMock.mockImplementation(() => Promise.resolve({
      claude: { authenticated: false },
      codex: { authenticated: false },
      opencode: { authenticated: false },
    }));
    getAgentReadinessMapMock.mockImplementation(() => Promise.resolve({}));
    getAgentCatalogEntriesMock.mockImplementation(() => Promise.resolve([]));
    localGenerationInventoryMock.mockImplementation(() => new Map());
    getAgentCatalogEntryMock.mockImplementation(() => Promise.resolve(null));
    getModelsMock.mockImplementation(() => Promise.resolve([]));
    runSingleQueryMock.mockImplementation(() => Promise.resolve('Test Chat Title'));
    getChatNameMock.mockImplementation(() => null);
    setSessionNameIfAbsentMock.mockImplementation(() => Promise.resolve(true));
  });

  it('generates and persists a title when enabled', async () => {
    await maybeGenerateChatTitle({
      chatId: '100',
      firstPrompt: 'Help me fix a bug',
      agents: mockAgents,
      settings: mockSettings,
      recentTitleIcons,
    });

    expect(runSingleQueryMock).toHaveBeenCalledTimes(1);
    const [prompt, opts] = runSingleQueryMock.mock.calls[0];
    expect(prompt).toContain('Help me fix a bug');
    expect(opts.agentId).toBe('claude');
    expect(opts.model).toBe('opus');
    expect(opts.thinkingMode).toBe('none');
    expect(opts.timeoutMs).toBe(110_000);
    expect(opts).not.toHaveProperty('projectPath');
    expect(opts).not.toHaveProperty('cwd');

    expect(setSessionNameIfAbsentMock).toHaveBeenCalledWith('100', 'Test Chat Title');
  });

  it('asks automatic generation to avoid recent icons and keep the icon first', async () => {
    await maybeGenerateChatTitle({
      chatId: '101',
      firstPrompt: 'Explain {RECENT_TITLE_ICONS}',
      agents: mockAgents,
      settings: mockSettings,
      recentTitleIcons: {
        getRecentIcons: () => ['🧪', '📦'],
      },
    });

    const [prompt] = runSingleQueryMock.mock.calls[0];
    expect(prompt).toContain(
      'Generate a concise, 2-5 word title with a leading emoji icon summarizing the chat history.',
    );
    expect(prompt).toContain('Use emojis that enhance understanding of the topic');
    expect(prompt).toContain(
      '### Recently Used Emojis to Avoid When Another Accurate Emoji Is Available:\n🧪 📦',
    );
    expect(prompt).toContain('<chat_history>\nExplain {RECENT_TITLE_ICONS}\n</chat_history>');
  });

  it('preserves string replacement patterns in the source message', async () => {
    const source = "printf $'x' and $` and $$ and $&";

    await maybeGenerateChatTitle({
      chatId: '102',
      firstPrompt: source,
      agents: mockAgents,
      settings: mockSettings,
      recentTitleIcons,
    });

    const [prompt] = runSingleQueryMock.mock.calls[0];
    expect(prompt).toContain(`<chat_history>\n${source}\n</chat_history>`);
    expect(prompt.match(/<\/chat_history>/g)).toHaveLength(1);
  });

  it('bounds source text before sending a title-generation request', async () => {
    const source = 'x'.repeat(40_000);

    await maybeGenerateChatTitle({
      chatId: '103',
      firstPrompt: source,
      agents: mockAgents,
      settings: mockSettings,
      recentTitleIcons,
    });

    const [prompt] = runSingleQueryMock.mock.calls[0];
    const history = prompt.match(/<chat_history>\n(?<source>.*)\n<\/chat_history>/s);
    expect(history?.groups?.source).toHaveLength(32_000);
  });

  it('does not discover or generate when auto-title is disabled', async () => {
    getUiSettingsMock.mockImplementation(() => Promise.resolve({
      chatTitle: { enabled: false },
    }));

    await maybeGenerateChatTitle({
      chatId: '200',
      firstPrompt: 'Hello',
      agents: mockAgents,
      settings: mockSettings,
      recentTitleIcons,
    });

    expect(runSingleQueryMock).not.toHaveBeenCalled();
    expect(setSessionNameMock).not.toHaveBeenCalled();
    expect(localGenerationInventoryMock).not.toHaveBeenCalled();
    expect(getAgentAuthStatusMapMock).not.toHaveBeenCalled();
    expect(getAgentReadinessMapMock).not.toHaveBeenCalled();
    expect(getAgentCatalogEntriesMock).not.toHaveBeenCalled();
    expect(getAgentCatalogEntryMock).not.toHaveBeenCalled();
  });

  it('does nothing when chatTitle config is absent', async () => {
    getUiSettingsMock.mockImplementation(() => Promise.resolve({}));

    await maybeGenerateChatTitle({
      chatId: '300',
      firstPrompt: 'Hello',
      agents: mockAgents,
      settings: mockSettings,
      recentTitleIcons,
    });

    expect(runSingleQueryMock).not.toHaveBeenCalled();
  });

  it('checks only Auto generation candidates and uses the highest-priority ready target', async () => {
    getUiSettingsMock.mockImplementation(() => Promise.resolve({}));
    getAgentAuthStatusMapMock.mockImplementation(async (_executorId, include) => Object.fromEntries(
      Object.entries({
        claude: { authenticated: false },
        codex: { authenticated: true },
        opencode: { authenticated: true },
      }).filter(([id]) => include?.has(id) ?? true),
    ));
    localGenerationInventoryMock.mockImplementation(() => new Map([
      ['claude', { priority: 5, model: 'haiku' }],
      ['codex', { priority: 10, model: 'gpt-5.5' }],
      ['amp', { priority: 15, model: 'medium' }],
      ['factory', { priority: 20, model: 'droid' }],
      ['opencode', { priority: 60, model: '' }],
      ['antigravity', null],
    ]));

    await maybeGenerateChatTitle({
      chatId: '301',
      firstPrompt: 'Hello',
      agents: mockAgents,
      settings: mockSettings,
      recentTitleIcons,
    });

    expect(runSingleQueryMock).toHaveBeenCalledTimes(1);
    const [, opts] = runSingleQueryMock.mock.calls[0];
    expect(opts.agentId).toBe('codex');
    expect(opts.model).toBe('gpt-5.5');
    expect(opts.thinkingMode).toBe('none');
    const candidates = new Set(['claude', 'codex', 'amp', 'factory']);
    expect(getAgentAuthStatusMapMock.mock.calls).toEqual([[undefined, candidates]]);
    expect(getAgentReadinessMapMock.mock.calls).toEqual([[
      { claude: { authenticated: false }, codex: { authenticated: true } },
      undefined, candidates,
    ]]);
    expect(getAgentCatalogEntriesMock).not.toHaveBeenCalled();
    expect(getAgentCatalogEntryMock).not.toHaveBeenCalled();
  });

  it('uses the integration-owned generation model from the catalog', async () => {
    getUiSettingsMock.mockImplementation(() => Promise.resolve({}));
    getAgentAuthStatusMapMock.mockImplementation(() => Promise.resolve({
      claude: { authenticated: false },
      codex: { authenticated: false },
      opencode: { authenticated: true },
    }));
    localGenerationInventoryMock.mockImplementation(() => new Map([
      ['opencode', { priority: 20, model: 'deepseek-v3' }],
    ]));

    await maybeGenerateChatTitle({
      chatId: '302',
      firstPrompt: 'Hello',
      agents: mockAgents,
      settings: mockSettings,
      recentTitleIcons,
    });

    expect(runSingleQueryMock).toHaveBeenCalledTimes(1);
    const [, opts] = runSingleQueryMock.mock.calls[0];
    expect(opts.agentId).toBe('opencode');
    expect(opts.model).toBe('deepseek-v3');
  });

  it('does not auto-enable OpenCode title generation when no OpenCode models were discovered', async () => {
    getUiSettingsMock.mockImplementation(() => Promise.resolve({}));
    getAgentAuthStatusMapMock.mockImplementation(() => Promise.resolve({
      claude: { authenticated: false },
      codex: { authenticated: false },
      opencode: { authenticated: true },
    }));
    localGenerationInventoryMock.mockImplementation(() => new Map([
      ['amp', { priority: 15, model: 'medium' }],
      ['opencode', { priority: 60, model: '' }],
    ]));

    await maybeGenerateChatTitle({
      chatId: '303',
      firstPrompt: 'Hello',
      agents: mockAgents,
      settings: mockSettings,
      recentTitleIcons,
    });

    expect(runSingleQueryMock).not.toHaveBeenCalled();
    expect(getAgentCatalogEntryMock).not.toHaveBeenCalled();
  });

  it('does nothing when firstPrompt is empty', async () => {
    await maybeGenerateChatTitle({
      chatId: '400',
      firstPrompt: '',
      agents: mockAgents,
      settings: mockSettings,
      recentTitleIcons,
    });

    expect(runSingleQueryMock).not.toHaveBeenCalled();
  });

  it('skips if a manual title already exists', async () => {
    getChatNameMock.mockImplementation(() => 'Manual Title');

    await maybeGenerateChatTitle({
      chatId: '500',
      firstPrompt: 'Some prompt',
      agents: mockAgents,
      settings: mockSettings,
      recentTitleIcons,
    });

    expect(runSingleQueryMock).not.toHaveBeenCalled();
  });

  it('preserves a manual title set while automatic generation is running', async () => {
    let resolveGeneration;
    let markGenerationStarted;
    const generationStarted = new Promise((resolve) => {
      markGenerationStarted = resolve;
    });
    runSingleQueryMock.mockImplementation(() => {
      markGenerationStarted();
      return new Promise((resolve) => {
        resolveGeneration = resolve;
      });
    });
    getChatNameMock.mockImplementation(() => null);
    setSessionNameIfAbsentMock.mockImplementation(() => Promise.resolve(false));

    const generation = maybeGenerateChatTitle({
      chatId: '501',
      firstPrompt: 'Some prompt',
      agents: mockAgents,
      settings: mockSettings,
      recentTitleIcons,
    });
    await generationStarted;
    resolveGeneration('Generated Title');
    await generation;

    expect(setSessionNameIfAbsentMock).toHaveBeenCalledWith('501', 'Generated Title');
    expect(setSessionNameMock).not.toHaveBeenCalled();
  });

  it('strips surrounding quotes from generated title', async () => {
    runSingleQueryMock.mockImplementation(() => Promise.resolve('"Quoted Title"'));

    await maybeGenerateChatTitle({
      chatId: '600',
      firstPrompt: 'A prompt',
      agents: mockAgents,
      settings: mockSettings,
      recentTitleIcons,
    });

    expect(setSessionNameIfAbsentMock).toHaveBeenCalledWith('600', 'Quoted Title');
  });

  it('does not persist an empty generated title', async () => {
    runSingleQueryMock.mockImplementation(() => Promise.resolve(''));

    await maybeGenerateChatTitle({
      chatId: '700',
      firstPrompt: 'A prompt',
      agents: mockAgents,
      settings: mockSettings,
      recentTitleIcons,
    });

    expect(setSessionNameMock).not.toHaveBeenCalled();
  });

  it('catches and logs errors without throwing', async () => {
    runSingleQueryMock.mockImplementation(() => Promise.reject(new Error('LLM timeout')));

    // Should not throw.
    await maybeGenerateChatTitle({
      chatId: '800',
      firstPrompt: 'A prompt',
      agents: mockAgents,
      settings: mockSettings,
      recentTitleIcons,
    });

    expect(setSessionNameMock).not.toHaveBeenCalled();
  });

  it('routes to the configured agent', async () => {
    getUiSettingsMock.mockImplementation(() => Promise.resolve({
      chatTitle: { enabled: true, agentId: 'opencode', model: 'anthropic/claude-sonnet-4-5' },
    }));

    await maybeGenerateChatTitle({
      chatId: '900',
      firstPrompt: 'Do something',
      agents: mockAgents,
      settings: mockSettings,
      recentTitleIcons,
    });

    const [, opts] = runSingleQueryMock.mock.calls[0];
    expect(opts.agentId).toBe('opencode');
    expect(opts.model).toBe('anthropic/claude-sonnet-4-5');
  });

  it('forwards explicit generation effort without normalization by agent', async () => {
    getUiSettingsMock.mockImplementation(() => Promise.resolve({
      chatTitle: {
        enabled: true,
        agentId: 'direct-openai-compatible',
        model: 'glm-5.2',
        thinkingMode: 'ultra',
      },
    }));

    await maybeGenerateChatTitle({
      chatId: 'effort-title',
      firstPrompt: 'Explain this change',
      agents: mockAgents,
      settings: mockSettings,
      recentTitleIcons,
    });

    expect(runSingleQueryMock.mock.calls[0][1]).toMatchObject({
      agentId: 'direct-openai-compatible',
      model: 'glm-5.2',
      thinkingMode: 'ultra',
      timeoutMs: 110_000,
    });
  });

  it('passes API provider metadata to configured title generation agent', async () => {
    getUiSettingsMock.mockImplementation(() => Promise.resolve({
      chatTitle: {
        enabled: true,
        agentId: 'direct-openai-compatible',
        model: 'glm-5.1',
        apiProviderId: 'zai',
        modelEndpointId: 'zai_openai',
        modelProtocol: 'openai-compatible',
      },
    }));

    await maybeGenerateChatTitle({
      chatId: '901',
      firstPrompt: 'Do something',
      agents: mockAgents,
      settings: mockSettings,
      recentTitleIcons,
    });

    const [, opts] = runSingleQueryMock.mock.calls[0];
    expect(opts.agentId).toBe('direct-openai-compatible');
    expect(opts.model).toBe('glm-5.1');
    expect(opts.apiProviderId).toBe('zai');
    expect(opts.modelEndpointId).toBe('zai_openai');
    expect(opts.modelProtocol).toBe('openai-compatible');
  });

  it('generates a manual title when automatic title generation is disabled with a configured model', async () => {
    getUiSettingsMock.mockImplementation(() => Promise.resolve({
      chatTitle: { enabled: false, agentId: 'claude', model: 'opus' },
    }));

    const result = await generateChatTitleFromMessage({
      chatId: '1000',
      message: 'Debug composer layout jumps',
      agents: mockAgents,
      settings: mockSettings,
      recentTitleIcons,
    });

    expect(result).toEqual({ chatId: '1000', title: 'Test Chat Title' });
    expect(runSingleQueryMock).toHaveBeenCalledTimes(1);
    expect(setSessionNameMock).toHaveBeenCalledWith('1000', 'Test Chat Title');
  });

  it('includes recent icons in generation from a message', async () => {
    getUiSettingsMock.mockImplementation(() => Promise.resolve({
      chatTitle: { enabled: false, agentId: 'claude', model: 'opus' },
    }));

    await generateChatTitleFromMessage({
      chatId: '1000',
      message: 'Debug composer layout jumps',
      agents: mockAgents,
      settings: mockSettings,
      recentTitleIcons: {
        getRecentIcons: () => ['🧭', '🪟'],
      },
    });

    const [prompt] = runSingleQueryMock.mock.calls[0];
    expect(prompt).toContain(
      '### Recently Used Emojis to Avoid When Another Accurate Emoji Is Available:\n🧭 🪟',
    );
  });

  it('manual title generation overwrites an existing title', async () => {
    getChatNameMock.mockImplementation(() => 'Existing Title');

    await generateChatTitleFromMessage({
      chatId: '1001',
      message: 'New source message',
      agents: mockAgents,
      settings: mockSettings,
      recentTitleIcons,
    });

    expect(runSingleQueryMock).toHaveBeenCalledTimes(1);
    expect(setSessionNameMock).toHaveBeenCalledWith('1001', 'Test Chat Title');
  });

  it('manual title generation auto-selects a ready generation model when auto title generation is disabled', async () => {
    getUiSettingsMock.mockImplementation(() => Promise.resolve({
      chatTitle: { enabled: false },
    }));
    getAgentAuthStatusMapMock.mockImplementation(() => Promise.resolve({
      claude: { authenticated: false },
      codex: { authenticated: true },
      opencode: { authenticated: false },
    }));
    getAgentCatalogEntriesMock.mockImplementation(() => Promise.resolve([
      { id: 'codex', models: [], generation: { priority: 10, model: 'gpt-5.5' } },
    ]));

    await generateChatTitleFromMessage({
      chatId: '1002',
      message: 'Generate this one-off title',
      agents: mockAgents,
      settings: mockSettings,
      recentTitleIcons,
    });

    const [, opts] = runSingleQueryMock.mock.calls[0];
    expect(opts.agentId).toBe('codex');
    expect(opts.model).toBe('gpt-5.5');
  });

  it('manual title generation throws when no generation target is available', async () => {
    getUiSettingsMock.mockImplementation(() => Promise.resolve({
      chatTitle: { enabled: false },
    }));

    await expect(generateChatTitleFromMessage({
      chatId: '1003',
      message: 'Hello',
      agents: mockAgents,
      settings: mockSettings,
      recentTitleIcons,
    })).rejects.toMatchObject({
      code: 'TITLE_GENERATION_UNAVAILABLE',
      status: 409,
    });
    expect(runSingleQueryMock).not.toHaveBeenCalled();
  });

  it('stops automatic discovery when manual title generation is cancelled', async () => {
    getUiSettingsMock.mockImplementation(() => Promise.resolve({
      chatTitle: { enabled: false },
    }));
    let markDiscoveryStarted;
    const discoveryStarted = new Promise((resolve) => {
      markDiscoveryStarted = resolve;
    });
    getAgentAuthStatusMapMock.mockImplementation(() => {
      markDiscoveryStarted();
      return new Promise(() => {});
    });
    getAgentCatalogEntriesMock.mockImplementation(() => new Promise(() => {}));
    const controller = new AbortController();

    const generation = generateChatTitleFromMessage({
      chatId: 'cancelled-title',
      message: 'Generate a title',
      agents: mockAgents,
      settings: mockSettings,
      recentTitleIcons,
      signal: controller.signal,
    });
    await discoveryStarted;
    controller.abort(new DOMException('request cancelled', 'AbortError'));

    await expect(generation).rejects.toMatchObject({
      code: 'TITLE_GENERATION_FAILED',
      status: 502,
    });
    expect(runSingleQueryMock).not.toHaveBeenCalled();
  });
});
