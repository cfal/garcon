import { describe, expect, it } from 'bun:test';
import { parseRenderScheduledPromptResponse } from '../scheduled-prompt-render.ts';

const chatId = '1000000000000001';

describe('scheduled prompt rendering contract', () => {
  it('preserves literal whitespace and the prospective chat ID', () => {
    expect(parseRenderScheduledPromptResponse({ success: true, chatId, expandedText: '  text\n' }))
      .toEqual({ success: true, chatId, expandedText: '  text\n' });
  });

  it('accepts 256,000 UTF-16 units for both source and rendered text', () => {
    const prompt = 'x'.repeat(256_000);
    expect(parseRenderScheduledPromptResponse({ success: true, chatId, expandedText: prompt })?.expandedText).toBe(prompt);
  });

  it.each([null, {}, { success: false, chatId, expandedText: 'text' }, { success: true, chatId: 'invalid', expandedText: 'text' }, { success: true, chatId, expandedText: 'x'.repeat(256_001) }])
    ('rejects malformed reply %#', value => expect(parseRenderScheduledPromptResponse(value)).toBeNull());
});
