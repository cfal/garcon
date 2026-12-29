import { expect, test } from 'bun:test';
import { parsePreambleDataResponse } from '../preamble-data.js';

test('ready data preserves controller JSON exactly', () => {
  const value = { type: 'json', text: '9007199254740993' };
  const entry = { key: 'count', value, bytes: 16, updatedAt: '2026-01-01T00:00:00Z', chatId: null };
  const reply = { state: 'ready', revision: 1, totalBytes: 16, entries: [entry] };
  expect(parsePreambleDataResponse(reply)).toEqual(reply);
  expect(() => parsePreambleDataResponse({ ...reply, entries: [{ ...entry, value: 1 }] })).toThrow();
});

test('unreadable data requires an explanation', () => {
  const reply = { state: 'unreadable', error: 'Unknown version' };
  expect(parsePreambleDataResponse(reply)).toEqual(reply);
  expect(() => parsePreambleDataResponse({ state: 'unreadable' })).toThrow();
});
