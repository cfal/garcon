import { test } from 'bun:test';
import { foldHandoffArtifactEntries, renderHandoffArtifactEntry } from '../../../../legacy/server/controller/chats/handoff-artifact/projection.ts';
import { renderFittedHandoffArtifact } from '../../../../legacy/server/controller/chats/handoff-artifact/xml.ts';

test('records the fixed handoff fold and frame', () => {
  const message = (ordinal: number, category: import('../../../../../common/transcript-entry-categories.ts').TranscriptEntryCategory, fields: Record<string, unknown>) =>
    ({ kind: 'message', ordinal, category, message: { timestamp: 'now', ...fields } } as const);
  const entries = [
    message(1, 'conversation', { type: 'user-message', content: '  printf fixture\n', metadata: { contentMode: 'literal' }, presentation: { origin: 'cli', style: 'notice', title: 'Fixture' } }),
    message(2, 'conversation', { type: 'assistant-message', content: 'answer <&> data:text/plain,fixture-secret' }),
    message(3, 'tool-calls', { type: 'bash-tool-use', command: 'echo synthetic', toolId: 'tool' }),
    message(4, 'tool-results', { type: 'tool-result', toolId: 'tool', content: 'result' }),
    message(5, 'diagnostics', { type: 'transcript-notice', content: 'gap', detail: { type: 'publication-gap' } }),
    message(6, 'diagnostics', { type: 'transcript-notice', content: 'carried', detail: { type: 'handoff-summary' } }),
    message(7, 'handoffs', { type: 'agent-switch', fromAgentId: 'codex', toAgentId: 'claude', fromModel: 'old' }),
    message(8, 'conversation', { type: 'compaction', summary: 'compact', trigger: 'auto' }),
    message(9, 'reasoning', { type: 'thinking', content: 'reasoning' }),
  ] as unknown as Parameters<typeof foldHandoffArtifactEntries>[0];
  const folded = foldHandoffArtifactEntries(entries);
  for (const entry of folded.entries) renderHandoffArtifactEntry(entry);
  renderFittedHandoffArtifact({ chat: { id: '1795856400000000', title: 'Synthetic <&>', agentId: 'codex', model: null },
    transcriptViewId: 'view', lastOrdinal: 9, contextWindowTokens: 1024, sourceFold: folded });
});
