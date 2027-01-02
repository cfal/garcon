import { expect, test } from 'bun:test';
import { renderAcceptanceReport } from '../acceptance-report.js';

test('the report follows the job status and names failures, missing clips and gaps', () => {
  const render = (status: string) => renderAcceptanceReport({
    scenarios: [{ id: 'chat-send', reason: '`web/src/a.ts`' }, { id: 'search', reason: '`b.rs`' }, { id: 'terminal', reason: '`c.rs`' }],
    gaps: ['No clip shows worktree.'],
  }, { 'chat-send': 'passed', search: 'failed' }, ['https://clips/1', undefined], { status, head: 'abc', run: 'https://run' });
  expect(render('success')).toStartWith('## UI acceptance passed\n');
  for (const text of [
    '## UI acceptance failed', 'Commit `abc` · [Run](https://run)',
    '### Send a chat message · passed · [Watch clip](https://clips/1)', 'Selected for: `web/src/a.ts`',
    '### Find a conversation · failed · No clip', '### Keep terminal output · did not run · No clip',
    'bun run acceptance --record --scenario chat-send', 'No clip shows worktree.',
  ]) expect(render('failure')).toContain(text);
});
