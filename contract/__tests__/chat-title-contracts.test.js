import { expect, test } from 'bun:test';
import { CHAT_TITLE_MAX_BYTES, isChatTitleWithinLimit } from '../chat-title-contracts.js';

test('chat titles enforce a UTF-8 byte bound', () => {
  for (const title of ['a'.repeat(CHAT_TITLE_MAX_BYTES), 'é'.repeat(CHAT_TITLE_MAX_BYTES / 2)]) {
    expect(isChatTitleWithinLimit(title)).toBe(true);
    expect(isChatTitleWithinLimit(title + 'x')).toBe(false);
  }
});
