import { expect, test } from 'bun:test';
import { parseRowSelection } from '../benchmark-selection.js';

const known = [
  { name: 'chat list, 1000 chats', clients: [1, 16] },
  { name: 'Fork 10,000 rows', clients: [1] },
  { name: 'Fan-out', clients: [1, 16, 64] },
];

test('selects every row when no entry is given', () => {
  const selection = parseRowSelection(undefined, known);
  expect(selection.filtered).toBe(false);
  expect(selection.selects('anything', 7)).toBe(true);
});

test('selects a named row at every client count, ignoring case', () => {
  const selection = parseRowSelection(['fork 10,000 ROWS'], known);
  expect(selection.selects('Fork 10,000 rows', 1)).toBe(true);
  expect(selection.selects('Fan-out', 1)).toBe(false);
});

test('narrows a row to one client count with an @ suffix', () => {
  const selection = parseRowSelection(['chat list, 1000 chats@1', 'Fan-out@64'], known);
  expect(selection.selects('chat list, 1000 chats', 1)).toBe(true);
  expect(selection.selects('chat list, 1000 chats', 16)).toBe(false);
  expect(selection.selects('Fan-out', 64)).toBe(true);
  expect(selection.selects('Fan-out', 16)).toBe(false);
  expect(selection.selectsAny([{ name: 'Fan-out', clients: [1, 16] }])).toBe(false);
});

test('refuses an entry that matches no row or client count', () => {
  expect(() => parseRowSelection(['Fork 10,000 row'], known)).toThrow('matched no benchmark row: Fork 10,000 row');
  expect(() => parseRowSelection(['Fan-out@8'], known)).toThrow('matched no benchmark row: Fan-out@8');
});
