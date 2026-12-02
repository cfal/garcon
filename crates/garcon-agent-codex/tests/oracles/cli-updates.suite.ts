import { expect, test } from 'bun:test';
import { codexStandaloneHome, parseCodexChannelRelease } from '../../../../legacy/server-agents/codex/src/agents/codex/cli-updates.ts';

test('standalone ownership paths from the original suite', () => {
  expect(codexStandaloneHome('/home/u/.codex/packages/standalone/0.170.0/bin/codex')).toBe('/home/u/.codex');
  expect(codexStandaloneHome('C:\\Users\\u\\.codex\\packages\\standalone\\0.170.0\\codex.exe')).toBe('C:\\Users\\u\\.codex');
  expect(codexStandaloneHome('/packages/standalone/codex')).toBe('/');
  expect(codexStandaloneHome('/usr/local/lib/node_modules/@openai/codex/bin/codex.js')).toBeNull();
});

test('release tag inputs from the original suite', () => {
  expect(parseCodexChannelRelease('{"tag_name":"rust-v0.170.0"}')).toBe('0.170.0');
  expect(parseCodexChannelRelease('{"tag_name":"v0.170.0"}')).toBeNull();
  expect(parseCodexChannelRelease('<html>')).toBeNull();
});
