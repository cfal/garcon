import { expect, test } from 'bun:test';
import { isDirectDelegatedChild } from '../../../../legacy/server/controller/chats/agent-delegation.ts';

test('uses the current parent, not the previous delegation', () => {
  const child = '1000000000000001';
  const previousParent = '1000000000000002';
  const otherParent = '1000000000000003';
  const currentParent = '1000000000000004';
  for (const parentChatId of [otherParent, currentParent, null]) {
    const chat = { parentChatId };
    expect(isDirectDelegatedChild(previousParent, child, chat)).toBe(false);
    expect(isDirectDelegatedChild(currentParent, child, chat)).toBe(parentChatId === currentParent);
  }
});
