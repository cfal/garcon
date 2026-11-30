import { expect, test } from 'bun:test';
import { aliasCodexReadlineEchoes, aliasOpenCodePermissionIds } from '../trace-literals.js';
import { firstDifference } from '../wildcard.js';

const msg = (digit: string) => `msg_${digit.repeat(12)}Abcdef01234567`;
const session = (digit: string) => `ses_${digit.repeat(12)}Abcdef01234567`;
const row = (messageID: string) => ({ message: {
  type: 'permission-request', requestedTool: { type: 'request-permissions-tool-use', permissions: { tool: { messageID } } },
} });
const committed = (messageID: string) => ({ type: 'chat-messages', messages: [row(messageID)] });
const transient = (messageID: string) => ({ type: 'chat-transient-feed-mutation', mutation: { kind: 'upsert', row: row(messageID) } });
const result = (raw: string, toolId = 'open_terminal') => ({
  type: 'chat-messages', messages: [{ message: { type: 'tool-result', toolId, content: { raw } } }],
});
const task = (id: string) => `<task id="${id}" state="completed">\n<task_result>\nSynthetic reply\n</task_result>\n</task>`;

test('aliases OpenCode message IDs only in typed permission tool data', () => {
  const ids = new Map<string, string>();
  const persisted = { ...committed(msg('1')), unrelated: msg('1') };
  const feed = transient(msg('1'));
  const invalid = transient(`${msg('1')}x`);
  aliasOpenCodePermissionIds(persisted, ids);
  aliasOpenCodePermissionIds(feed, ids);
  aliasOpenCodePermissionIds(invalid, ids);
  expect(persisted).toEqual({ ...committed('{{opencodeMessageId1}}'), unrelated: msg('1') });
  expect(feed).toEqual(transient('{{opencodeMessageId1}}'));
  expect(invalid).toEqual(transient(`${msg('1')}x`));
  const unrelatedFrame = { ...committed(msg('2')), type: 'other-event' };
  aliasOpenCodePermissionIds(unrelatedFrame, ids);
  expect(unrelatedFrame.messages).toEqual([row(msg('2'))]);
});

test('preserves OpenCode permission correlation across frames and rejects a broken reference', () => {
  const variant = (first: string, second: string, reference: string) => {
    const ids = new Map<string, string>();
    const frames = [committed(first), committed(second), transient(reference)];
    frames.forEach(frame => aliasOpenCodePermissionIds(frame, ids));
    return frames;
  };
  const expected = variant(msg('1'), msg('2'), msg('1'));
  expect(variant(msg('3'), msg('4'), msg('3'))).toEqual(expected);
  expect(firstDifference(expected, variant(msg('3'), msg('4'), msg('4')))).toMatchObject({
    path: '$[2].mutation.row.message.requestedTool.permissions.tool.messageID',
    kind: 'value',
  });
});

test('aliases only the OpenCode session ID in a synthetic task result', () => {
  const ids = new Map<string, string>();
  const first = result(task(session('1')));
  const second = result(task(session('2')));
  const again = result(task(session('1')));
  const nearMiss = result(`ordinary output\n${task(session('1'))}`);
  const invalid = result(task(`${session('1')}_other`));
  for (const frame of [first, second, again, nearMiss, invalid]) aliasOpenCodePermissionIds(frame, ids);
  expect(first).toEqual(result(task('{{opencodeSessionId1}}')));
  expect(again).toEqual(first);
  expect(second).toEqual(result(task('{{opencodeSessionId2}}')));
  expect(firstDifference(again, second)).toMatchObject({ path: '$.messages[0].message.content.raw', kind: 'value' });
  expect(nearMiss).toEqual(result(`ordinary output\n${task(session('1'))}`));
  expect(invalid).toEqual(result(task(`${session('1')}_other`)));
});

test('aliases only exact registered marker suffixes in a Codex readline echo', () => {
  const ids = new Map<string, string>();
  const first = 'a'.repeat(32);
  const second = 'b'.repeat(32);
  const markers = new Set([`SCRIPTED_CODEX_STDIN_FIRST_${first}`, `SCRIPTED_CODEX_STDIN_SECOND_${second}`]);
  const retained = [
    `STDIN_FIRST_${first}\r\n`,
    `\r<OTHER_FIRST_${first}\r\n`,
    `\r<STDIN_FIRST_${'d'.repeat(32)}\r\n`,
    `\r<STDIN_FIRST_${first}extra\r\n`,
  ].join('');
  const frame = result(`bash-5.2$ \r<_CODEX_STDIN_FIRST_${first}\r\n\r<STDIN_SECOND_${second}; exit\r\n${retained}`);
  aliasCodexReadlineEchoes(frame, markers, ids);
  expect(frame).toEqual(result(`bash-5.2$ \r<_CODEX_STDIN_FIRST_{{marker1}}\r\n\r<STDIN_SECOND_{{marker2}}; exit\r\n${retained}`));
  const croppedFirst = result(`\r<${first}\r\n`);
  const croppedSecond = result(`\r<${second}\r\n`);
  const otherTool = result(`\r<${second}\r\n`, 'other_terminal');
  aliasCodexReadlineEchoes(croppedFirst, markers, ids);
  aliasCodexReadlineEchoes(croppedSecond, markers, ids);
  aliasCodexReadlineEchoes(otherTool, markers, ids);
  expect(croppedFirst).toEqual(result('\r<{{marker1}}\r\n'));
  expect(croppedSecond).toEqual(result('\r<{{marker2}}\r\n'));
  expect(otherTool).toEqual(result(`\r<${second}\r\n`, 'other_terminal'));
});
