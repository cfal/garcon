import { expect, test } from 'bun:test';
import { reportError } from '../../integration-tests/acceptance/report.js';
import { renderAcceptanceReport } from '../acceptance-report.js';
import type { AcceptanceResult } from '../../integration-tests/acceptance/report.js';

test('only the failed assertion and operation reach the published report', () => {
  const sensitive = 'http://localhost:1234/token /home/profile secret-value';
  expect(reportError(new Error('expect(received).toEqual(expected)\n' + sensitive), 'sending'))
    .toBe('toEqual assertion failed while sending');
  expect(reportError(new Error(sensitive), 'sending')).toBe('Failure while sending');
  expect(reportError(new Error('Unexpected browser errors: ' + sensitive), 'checking the page'))
    .toBe('Unexpected browser errors while checking the page');
});

const revision = {
  head: 'a'.repeat(40), tested: 'b'.repeat(40), server: 'https://github.com', repository: 'team/project', run: '27',
};
const result: AcceptanceResult = {
  id: 'chat-send', title: 'Send', expectation: 'One reply', backend: 'local', viewport: { width: 900, height: 600 },
  result: 'passed', error: null, clip: 'chat-send.webm', browserVersion: '123', durationMs: 7000,
};
const artifact = { name: 'acceptance-chat-send-aaaaaaa.webm', id: 43, expired: false };
const plan = { scenarios: [{ id: 'chat-send', reasons: ['[link](bad)\n# heading'] }], gaps: ['<script>'] };

test('links the head-specific artifact and puts escaped failures first', () => {
  const report = renderAcceptanceReport({ scenarios: [result, {
    ...result, id: 'search', result: 'failed', title: 'Find', error: '@team <bad> `code`',
  }] }, plan, [artifact], revision);
  expect(report.indexOf('Find · failed')).toBeLessThan(report.indexOf('Send · passed'));
  for (const text of [revision.head, revision.tested, '/runs/27/artifacts/43', '900 × 600', 'local', 'One reply',
    'Last error', 'Coverage gaps', 'bun run acceptance --scenario chat-send --record']) expect(report).toContain(text);
  expect(report).not.toMatch(/@team|<bad>|<script>|\[link\]|\n# heading|`code`/);
});

test('missing, stale and expired artifacts never create a clip link', () => {
  for (const items of [[], [{ ...artifact, name: 'acceptance-chat-send-bbbbbbb.webm' }], [{ ...artifact, expired: true }]]) {
    const markdown = renderAcceptanceReport({ scenarios: [result] }, plan, items, revision);
    expect(markdown).toContain(items[0]?.expired ? 'Clip expired' : 'Clip missing');
    expect(markdown).not.toContain('/artifacts/');
  }
  expect(() => renderAcceptanceReport({ scenarios: [{ ...result, id: 'bad;cmd' }] }, plan, [], revision)).toThrow();
});

test('a partial report identifies planned journeys without results', () => {
  const markdown = renderAcceptanceReport({ scenarios: [] }, plan, [artifact], revision);
  expect(markdown).toContain('chat-send · No result · Clip missing');
  expect(markdown).not.toContain('/artifacts/');
});
