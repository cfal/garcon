import { describe, expect, it } from 'bun:test';
import { parseSetChatParentResponse } from '../chat-parent-contracts.ts';

const chatId = '1783725900000200';
const parentChatId = '1783725900000201';

describe('chat parent contracts', () => {
  it.each([null, parentChatId])('accepts explicit desired parent %s', (parent) => {
    const response = { success: true, chatId, parentChatId: parent, changed: true };
    expect(parseSetChatParentResponse(response)).toEqual(response);
  });

  it('rejects malformed acknowledgements and provenance fields', () => {
    const response = { success: true, chatId, parentChatId, changed: false };
    for (const patch of [
      { success: false }, { changed: undefined }, { chatId: 'title' }, { extra: true },
      { parentChatId: undefined }, { parentChatId: chatId }, { parentChatId: '' },
      { parentChatId: { chatId: parentChatId, relation: 'delegation' } },
      { parentChat: null }, { lineage: null },
    ]) expect(parseSetChatParentResponse({ ...response, ...patch })).toBeNull();
  });
});
