import { describe, expect, it } from 'bun:test';
import { normalizeChatTagConflictResponse, normalizeChatTagsMutationResponse, normalizeRecoverChatTagsResponse } from '../chat-tag-mutations.ts';

describe('chat tag mutation responses', () => {
  it('parses canonical mutation and recovery responses', () => {
    expect(normalizeChatTagsMutationResponse({
      success: true,
      chatId: 'chat-1',
      tags: ['ready', 'web'],
      addedTags: ['ready'],
      removedTags: [],
    })).toEqual({
      success: true,
      chatId: 'chat-1',
      tags: ['ready', 'web'],
      addedTags: ['ready'],
      removedTags: [],
    });
    expect(normalizeRecoverChatTagsResponse({
      success: true,
      chatId: 'chat-1',
      tags: ['ready'],
    })).toEqual({ success: true, chatId: 'chat-1', tags: ['ready'] });
  });

  it('rejects unknown keys and noncanonical tag arrays', () => {
    expect(normalizeChatTagsMutationResponse({
      success: true,
      chatId: 'chat-1',
      tags: ['Ready'],
      addedTags: [],
      removedTags: [],
    })).toBeNull();
    expect(normalizeRecoverChatTagsResponse({
      success: true,
      chatId: 'chat-1',
      tags: [],
      extra: true,
    })).toBeNull();
  });

  it('parses a canonical tag conflict and rejects incomplete payloads', () => {
    expect(normalizeChatTagConflictResponse({
      success: false,
      error: 'Chat tags changed',
      errorCode: 'CHAT_TAG_REVISION_CONFLICT',
      retryable: true,
      currentTags: ['approved', 'ready'],
    })).toEqual({
      success: false,
      error: 'Chat tags changed',
      errorCode: 'CHAT_TAG_REVISION_CONFLICT',
      retryable: true,
      currentTags: ['approved', 'ready'],
    });
    expect(normalizeChatTagConflictResponse({
      success: false,
      error: 'Chat tags changed',
      errorCode: 'CHAT_TAG_REVISION_CONFLICT',
      retryable: true,
    })).toBeNull();
  });
});
