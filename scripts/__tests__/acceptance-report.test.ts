import { expect, test } from 'bun:test';
import { renderAcceptanceReport } from '../acceptance-report.js';

test('the report links each clip and names failures, missing clips and gaps', () => {
  const report = renderAcceptanceReport({
    scenarios: [{ id: 'chat-send', reason: '`web/src/a.ts`' }, { id: 'search', reason: '`b.rs`' }, { id: 'terminal', reason: '`c.rs`' }],
    gaps: ['No clip shows worktree.'],
  }, { 'chat-send': 'passed', search: 'failed' }, ['https://clips/1', undefined], { head: 'abc', run: 'https://run' });
  for (const text of [
    '## UI acceptance failed', 'Commit `abc` · [Run](https://run)',
    '### Send a chat message · passed · [Watch clip](https://clips/1)', 'Selected for: `web/src/a.ts`',
    '### Find a conversation · failed · No clip', '### Keep terminal output · did not run · No clip',
    'bun run acceptance --record --scenario chat-send', 'No clip shows worktree.',
  ]) expect(report).toContain(text);
});
