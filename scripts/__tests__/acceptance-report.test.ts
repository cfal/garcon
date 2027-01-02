import { expect, test } from 'bun:test';
import { reportError } from '../../integration-tests/acceptance/report.js';
import { throwingRejectionOf } from '../../integration-tests/support/promise-assertions.js';
import { listArtifacts, renderAcceptanceReport } from '../acceptance-report.js';
import type { AcceptanceResult } from '../../integration-tests/acceptance/report.js';

test('only the failed assertion and operation reach the published report', () => {
  const sensitive = 'http://localhost:1234/token /home/synthetic secret-value';
  expect(reportError(new Error('expect(received).toEqual(expected)\n' + sensitive), 'sending'))
    .toBe('toEqual assertion failed while sending');
  expect(reportError(new Error(sensitive), 'sending')).toBe('Failure while sending');
  expect(reportError(new Error('Unexpected browser errors: ' + sensitive), 'checking the page'))
    .toBe('Unexpected browser errors while checking the page');
});

const revision = {
  head: 'a'.repeat(40), tested: 'b'.repeat(40), server: 'https://github.com', repository: 'team/project', run: '27', attempt: '2',
};
const result: AcceptanceResult = {
  id: 'chat-send', title: 'Send', expectation: 'One reply', backend: 'local', viewport: { width: 900, height: 600 },
  result: 'passed', error: null, clip: 'chat-send.webm', browserVersion: '123', durationMs: 7000,
};
const artifact = { name: 'acceptance-chat-send-aaaaaaa-2.webm', id: 43, expired: false };
const plan = { scenarios: [{ id: 'chat-send', reasons: ['[link](bad)\n# heading'] }], gaps: ['<script>'] };

test('links the head-specific artifact and puts escaped failures first', () => {
  const report = renderAcceptanceReport({ scenarios: [result, {
    ...result, id: 'search', result: 'failed', title: 'Find', error: '@team <bad> `code`',
  }] }, plan, [artifact], revision);
  expect(report.indexOf('<code>Find</code>')).toBeLessThan(report.indexOf('<code>Send</code>'));
  for (const text of [revision.head, revision.tested, '/runs/27/artifacts/43', '900 × 600', 'local', 'One reply',
    'Last error', 'Coverage gaps', 'bun run acceptance --scenario chat-send --record']) expect(report).toContain(text);
  expect(report).not.toMatch(/@team|<bad>|<script>|\[link\]|\n# heading|`code`/);
});

test('missing, stale and expired artifacts never create a clip link', () => {
  for (const items of [[], [{ ...artifact, name: 'acceptance-chat-send-bbbbbbb-2.webm' }], [{ ...artifact, expired: true }]]) {
    const markdown = renderAcceptanceReport({ scenarios: [result] }, plan, items, revision);
    expect(markdown).toContain(items[0]?.expired ? 'Clip expired' : 'Clip missing');
    expect(markdown).not.toContain('/artifacts/');
  }
  expect(() => renderAcceptanceReport({ scenarios: [{ ...result, id: 'bad;cmd' }] }, plan, [], revision)).toThrow();
});

test('a partial report identifies planned journeys without results', () => {
  const markdown = renderAcceptanceReport({ scenarios: [] }, plan, [artifact], revision);
  expect(markdown).toContain('<code>chat-send</code> · No result · Clip missing');
  expect(markdown).not.toContain('/artifacts/');
});

test('only link individual clips from the tested attempt', () => {
  const prior = { ...artifact, id: 21, name: 'acceptance-chat-send-aaaaaaa-1.webm' };
  const report = { scenarios: [result] };
  expect(renderAcceptanceReport(report, plan, [prior], revision)).toContain('Clip missing');
  const current = renderAcceptanceReport(report, plan, [prior, artifact], revision);
  expect(current).toContain('/artifacts/43)');
  expect(current).not.toContain('/artifacts/21)');
  expect(() => renderAcceptanceReport(report, plan, [artifact], { ...revision, attempt: '' })).toThrow();
});

test('use plan order for bundled clips even when failures move to the top', () => {
  const scenarios = Array.from({ length: 7 }, (_, index) => ({
    ...result, id: 'case-' + index, clip: 'case-' + index + '.webm', reasons: ['fixture'],
  }));
  const selection = { scenarios, gaps: [] };
  const report = { scenarios: [{ ...scenarios[6], result: 'failed' as const }, ...scenarios.slice(0, 6)] };
  const bundle = { name: 'acceptance-' + revision.head + '-2', id: 91, expired: false };
  const sixth = { ...artifact, name: 'acceptance-case-5-aaaaaaa-2.webm' };
  const markdown = renderAcceptanceReport(report, selection, [bundle, sixth], { ...revision, attempt: '2' });
  expect(markdown).toContain('<code>failed</code> · [Download bundle]');
  expect(markdown).toContain('/artifacts/91)');
  expect(markdown).toContain('/artifacts/43)');
  expect(renderAcceptanceReport(report, selection, [bundle], { ...revision, attempt: '3' })).not.toContain('/artifacts/91)');
  expect(renderAcceptanceReport(report, selection, [{ ...bundle, expired: true }], revision)).toContain('<code>failed</code> · Clip expired');
});

test('file content cannot create bare links or Markdown block markers', () => {
  const malicious = { ...result, title: 'www.EXAMPLE.ORG', expectation: '---' };
  const markdown = renderAcceptanceReport({ scenarios: [malicious] }, { ...plan, gaps: ['===', '- item'] }, [], revision);
  expect(markdown).not.toMatch(/www\.|---|===|- item/);
});

test('mentions and repository references render as inert code', () => {
  const unsafe = '@name owner/repo#1 www.EXAMPLE.ORG';
  const markdown = renderAcceptanceReport({ scenarios: [{ ...result, title: unsafe }] },
    { scenarios: [{ id: result.id, reasons: [unsafe] }], gaps: ['</code>@name', '---'] }, [], revision);
  const html = Bun.markdown.html(markdown);
  expect(html.split('<code>' + unsafe + '</code>')).toHaveLength(3);
  expect(html).toContain('<code>&lt;/code&gt;@name</code>');
  expect(html).not.toMatch(/<hr|href="[^"]*EXAMPLE/);
});

test('a brief GitHub error does not lose the artifact list', async () => {
  const artifact = { id: 7, name: 'acceptance-chat-send-abcdef0-1.webm', expired: false };
  const answers = (failures: number) => () => failures-- > 0
    ? { exitCode: 1, stdout: Buffer.from('unavailable') }
    : { exitCode: 0, stdout: Buffer.from(JSON.stringify([{ artifacts: [artifact] }, { artifacts: [] }])) };
  expect(await listArtifacts(answers(2), [0, 0])).toEqual([artifact]);
  expect(await throwingRejectionOf(listArtifacts(answers(3), [0, 0]))).toThrow('Could not list acceptance artifacts');
});
