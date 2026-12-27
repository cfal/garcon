import { describe, expect, it } from 'bun:test';
import {
  normalizeAgentSwitchCompactionUiSettings,
  normalizeChatTitleUiSettings,
  normalizeCommitMessageUiSettings,
  normalizeEffectiveGenerationSettingsResponse,
  normalizePromptRefinementUiSettings,
  normalizeRemoteFeatureSettings,
  normalizeRemoteSettingsSnapshot,
} from '../settings.js';
import { GENERATION_PROMPT_TEMPLATE_MAX_LENGTH } from '../generation-prompts.js';

describe('generation settings contracts', () => {
  it('normalizes the versioned effective generation response independently of settings', () => {
    const encoded = JSON.stringify({
      settingsVersion: 7,
      effective: { chatTitle: { enabled: false, agentId: 'codex', model: 'gpt-5.5', thinkingMode: 'medium' } },
    });
    expect(normalizeEffectiveGenerationSettingsResponse(JSON.parse(encoded))).toEqual(JSON.parse(encoded));
    expect(normalizeEffectiveGenerationSettingsResponse({ settingsVersion: 0, effective: {} }))
      .toEqual({ settingsVersion: 0, effective: {} });
    for (const invalid of [{ effective: {} }, { settingsVersion: 1 }, { settingsVersion: -1, effective: {} }]) {
      expect(normalizeEffectiveGenerationSettingsResponse(invalid)).toBeNull();
    }
  });

  it('keeps supported feature settings when persisted data includes obsolete switches', () => {
    expect(normalizeRemoteFeatureSettings({
      agentCommands: { enabled: false },
      transcriptSearch: { enabled: true },
    })).toEqual({ transcriptSearch: { enabled: true } });
  });

  it('accepts only supported compaction context-window presets', () => {
    for (const contextWindowTokens of [200_000, 500_000, 1_000_000]) {
      expect(normalizeAgentSwitchCompactionUiSettings({ contextWindowTokens }))
        .toEqual({ contextWindowTokens });
    }

    for (const contextWindowTokens of ['500000', 500_000.5, 250_000, null]) {
      expect(normalizeAgentSwitchCompactionUiSettings({
        enabled: true,
        contextWindowTokens,
      })).toEqual({ enabled: true });
    }
  });

  it('keeps title settings limited to title generation fields', () => {
    expect(normalizeChatTitleUiSettings({
      enabled: true,
      agentId: 'codex',
      model: 'gpt-5.5',
      thinkingMode: 'medium',
      customPrompt: 'Unsupported title prompt',
      useCommonDirPrefix: true,
    })).toEqual({
      enabled: true,
      agentId: 'codex',
      model: 'gpt-5.5',
      thinkingMode: 'medium',
    });
  });

  it('keeps commit-only prompt fields while dropping title-only enabled state', () => {
    expect(normalizeCommitMessageUiSettings({
      enabled: false,
      agentId: 'codex',
      model: 'gpt-5.5',
      customPrompt: 'Summarize the diff',
      useCommonDirPrefix: true,
    })).toEqual({
      agentId: 'codex',
      model: 'gpt-5.5',
      customPrompt: 'Summarize the diff',
      useCommonDirPrefix: true,
    });
  });

  it('keeps refinement prompt fields while dropping unrelated target fields', () => {
    expect(normalizePromptRefinementUiSettings({
      enabled: false,
      agentId: 'codex',
      model: 'gpt-5.5',
      customPrompt: 'Refine {{USER_PROMPT}}',
      useCommonDirPrefix: true,
    })).toEqual({
      agentId: 'codex',
      model: 'gpt-5.5',
      customPrompt: 'Refine {{USER_PROMPT}}',
    });
  });

  it('drops oversized prompt templates without losing valid selection fields', () => {
    const oversized = 'x'.repeat(GENERATION_PROMPT_TEMPLATE_MAX_LENGTH + 1);
    expect(normalizeCommitMessageUiSettings({ agentId: 'codex', customPrompt: oversized }))
      .toEqual({ agentId: 'codex' });
    expect(normalizePromptRefinementUiSettings({ agentId: 'codex', customPrompt: oversized }))
      .toEqual({ agentId: 'codex' });
  });

  it('strips commit-only fields from persisted and effective title snapshots', () => {
    const snapshot = normalizeRemoteSettingsSnapshot({
      version: 1,
      features: { transcriptSearch: { enabled: false } },
      ui: {
        chatTitle: {
          enabled: true,
          agentId: 'codex',
          model: 'gpt-5.5',
          thinkingMode: 'medium',
          customPrompt: 'Unsupported title prompt',
          useCommonDirPrefix: true,
        },
        commitMessage: {
          agentId: 'codex',
          model: 'gpt-5.5',
          thinkingMode: 'medium',
          customPrompt: 'Summarize the diff',
          useCommonDirPrefix: true,
        },
        promptRefinement: {
          agentId: 'codex',
          model: 'gpt-5.5',
          thinkingMode: 'medium',
          customPrompt: 'Refine {{USER_PROMPT}}',
          enabled: false,
          useCommonDirPrefix: true,
        },
      },
      uiEffective: {
        chatTitle: {
          enabled: true,
          agentId: 'codex',
          model: 'gpt-5.5',
          thinkingMode: 'medium',
          customPrompt: 'Unsupported title prompt',
          useCommonDirPrefix: true,
        },
        commitMessage: {
          agentId: 'codex',
          model: 'gpt-5.5',
          thinkingMode: 'medium',
          customPrompt: 'Summarize the diff',
          useCommonDirPrefix: true,
        },
        promptRefinement: {
          agentId: 'codex',
          model: 'gpt-5.5',
          thinkingMode: 'medium',
          customPrompt: 'Refine {{USER_PROMPT}}',
          enabled: false,
          useCommonDirPrefix: true,
        },
      },
      paths: {
        pinnedProjectPaths: [],
        browseStartPath: '',
        recentProjectPaths: [],
      },
      pinnedChatIds: [],
      recentAgentSettings: [],
      executionDefaults: {
        global: {
          permissionMode: 'default',
          thinkingMode: 'none',
          agentSettingsById: {},
        },
        byAgent: {},
      },
      projectBasePath: '',
      telegram: {
        botTokenAvailable: false,
        botUsername: null,
        botFirstName: null,
        recipientUsername: null,
        recipientDisplayName: null,
        recipientLinked: false,
        pendingLink: false,
        linkUrl: null,
      },
    });

    expect(snapshot?.ui.chatTitle).not.toHaveProperty('customPrompt');
    expect(snapshot?.ui.chatTitle).not.toHaveProperty('useCommonDirPrefix');
    expect(snapshot?.uiEffective.chatTitle).not.toHaveProperty('customPrompt');
    expect(snapshot?.uiEffective.chatTitle).not.toHaveProperty('useCommonDirPrefix');
    expect(snapshot?.ui.commitMessage).toMatchObject({
      customPrompt: 'Summarize the diff',
      useCommonDirPrefix: true,
    });
    expect(snapshot?.uiEffective.commitMessage).toMatchObject({
      customPrompt: 'Summarize the diff',
      useCommonDirPrefix: true,
    });
    expect(snapshot?.ui.promptRefinement).toEqual({
      agentId: 'codex',
      model: 'gpt-5.5',
      thinkingMode: 'medium',
      customPrompt: 'Refine {{USER_PROMPT}}',
    });
    expect(snapshot?.uiEffective.promptRefinement).toEqual({
      agentId: 'codex',
      model: 'gpt-5.5',
      thinkingMode: 'medium',
      customPrompt: 'Refine {{USER_PROMPT}}',
    });
  });

  it('requires a supported context window in effective compaction settings', () => {
    const base = {
      version: 1,
      features: { transcriptSearch: { enabled: false } },
      ui: {},
      paths: { pinnedProjectPaths: [], browseStartPath: '', recentProjectPaths: [] },
      pinnedChatIds: [],
      recentAgentSettings: [],
      executionDefaults: {
        global: {
          permissionMode: 'default',
          thinkingMode: 'none',
          agentSettingsById: {},
        },
        byAgent: {},
      },
      projectBasePath: '',
      telegram: {
        botTokenAvailable: false,
        botUsername: null,
        botFirstName: null,
        recipientUsername: null,
        recipientDisplayName: null,
        recipientLinked: false,
        pendingLink: false,
        linkUrl: null,
      },
    };
    const compaction = {
      enabled: true,
      agentId: 'codex',
      model: 'gpt-5.5',
      thinkingMode: 'medium',
    };

    for (const contextWindowTokens of [200_000, 500_000, 1_000_000]) {
      expect(normalizeRemoteSettingsSnapshot({
        ...base,
        uiEffective: {
          agentSwitchCompaction: { ...compaction, contextWindowTokens },
        },
      })?.uiEffective.agentSwitchCompaction?.contextWindowTokens)
        .toBe(contextWindowTokens);
    }

    for (const contextWindowTokens of [undefined, '500000', 500_000.5, 250_000, null]) {
      expect(normalizeRemoteSettingsSnapshot({
        ...base,
        uiEffective: {
          agentSwitchCompaction: { ...compaction, contextWindowTokens },
        },
      })?.uiEffective.agentSwitchCompaction).toBeUndefined();
    }
  });
});

describe('remote hidden bash command settings', () => {
  function makeSnapshot(ui) {
    return {
      version: 1,
      features: { transcriptSearch: { enabled: false } },
      ui,
      uiEffective: {},
      paths: { pinnedProjectPaths: [], browseStartPath: '', recentProjectPaths: [] },
      pinnedChatIds: [],
      recentAgentSettings: [],
      executionDefaults: {
        global: {
          permissionMode: 'default',
          thinkingMode: 'none',
          agentSettingsById: {},
        },
        byAgent: {},
      },
      projectBasePath: '',
      telegram: {
        botTokenAvailable: false,
        botUsername: null,
        botFirstName: null,
        recipientUsername: null,
        recipientDisplayName: null,
        recipientLinked: false,
        pendingLink: false,
        linkUrl: null,
      },
    };
  }

  it('normalizes and deduplicates the canonical list', () => {
    const snapshot = normalizeRemoteSettingsSnapshot(makeSnapshot({
      hiddenBashCommandPatterns: [
        { pattern: 'git *', mode: 'glob' },
        { pattern: '^cargo', mode: 'regex' },
        { pattern: 'git *', mode: 'glob' },
      ],
    }));

    expect(snapshot?.ui.hiddenBashCommandPatterns).toEqual([
      { pattern: 'git *', mode: 'glob' },
      { pattern: '^cargo', mode: 'regex' },
    ]);
  });

  it('drops a malformed optional list without rejecting the snapshot', () => {
    const snapshot = normalizeRemoteSettingsSnapshot(makeSnapshot({
      pinnedInsertPosition: 'bottom',
      hiddenBashCommandPatterns: [{ pattern: '([unclosed', mode: 'regex' }],
    }));

    expect(snapshot?.ui).toEqual({ pinnedInsertPosition: 'bottom' });
  });
});

describe('remote Telegram status', () => {
  const base = {
    botTokenAvailable: true,
    recipientLinked: false,
    pendingLink: true,
  };

  it('keeps a pending link identity only when the controller reports one', () => {
    const withIdentity = normalizeRemoteSettingsSnapshot(snapshotWithTelegram({ ...base, pendingLinkId: 'synthetic-link' }));
    expect(withIdentity?.telegram.pendingLinkId).toBe('synthetic-link');
    const without = normalizeRemoteSettingsSnapshot(snapshotWithTelegram({ ...base, pendingLinkId: null }));
    expect(without?.telegram).not.toHaveProperty('pendingLinkId');
    expect(normalizeRemoteSettingsSnapshot(snapshotWithTelegram({ ...base, pendingLinkId: 7 }))).toBeNull();
  });
});

function snapshotWithTelegram(telegram) {
  return {
    version: 1,
    features: { transcriptSearch: { enabled: false } },
    ui: {},
    uiEffective: {},
    paths: { pinnedProjectPaths: [], browseStartPath: '', recentProjectPaths: [] },
    pinnedChatIds: [],
    recentAgentSettings: [],
    executionDefaults: {
      global: { permissionMode: 'default', thinkingMode: 'none', agentSettingsById: {} },
      byAgent: {},
    },
    projectBasePath: '',
    telegram,
  };
}

describe('remote Telegram status revision', () => {
  const base = { botTokenAvailable: true, recipientLinked: false, pendingLink: false };

  it('reports a positive revision and rejects malformed revisions', () => {
    expect(normalizeRemoteSettingsSnapshot(snapshotWithTelegram({ ...base, revision: 4 }))?.telegram.revision).toBe(4);
    expect(normalizeRemoteSettingsSnapshot(snapshotWithTelegram({ ...base, revision: 0 }))?.telegram).not.toHaveProperty('revision');
    expect(normalizeRemoteSettingsSnapshot(snapshotWithTelegram(base))?.telegram).not.toHaveProperty('revision');
    for (const key of ['storageUnavailable', 'botTokenUnreadable']) {
      expect(normalizeRemoteSettingsSnapshot(snapshotWithTelegram(base))?.telegram).not.toHaveProperty(key);
      expect(normalizeRemoteSettingsSnapshot(snapshotWithTelegram({ ...base, [key]: true }))?.telegram[key]).toBe(true);
      expect(normalizeRemoteSettingsSnapshot(snapshotWithTelegram({ ...base, [key]: 'yes' }))).toBeNull();
    }
    for (const revision of [-1, 1.5, '3']) {
      expect(normalizeRemoteSettingsSnapshot(snapshotWithTelegram({ ...base, revision }))).toBeNull();
    }
  });

  it('reports storage unavailability only when the controller sets it', () => {
    expect(normalizeRemoteSettingsSnapshot(snapshotWithTelegram({ ...base, storageUnavailable: true }))?.telegram.storageUnavailable).toBe(true);
    expect(normalizeRemoteSettingsSnapshot(snapshotWithTelegram({ ...base, storageUnavailable: false }))?.telegram).not.toHaveProperty('storageUnavailable');
    expect(normalizeRemoteSettingsSnapshot(snapshotWithTelegram(base))?.telegram).not.toHaveProperty('storageUnavailable');
    expect(normalizeRemoteSettingsSnapshot(snapshotWithTelegram({ ...base, storageUnavailable: 'yes' }))).toBeNull();
  });
});
