import { describe, expect, it } from 'bun:test';
import { PROMPT_REFINEMENT_DRAFT_MAX_LENGTH, normalizeRefinePromptRequest, normalizeRefinePromptResponse } from '../prompt-refinement.js';
import { PREAMBLE_CONTENT_MAX_LENGTH } from '../preambles.js';
import { TICKET_LIMITS } from '../tickets.js';

const PROMPT_REFINEMENT_OUTPUT_MAX_LENGTH = 64_000;

describe('prompt refinement contracts', () => {
  it.each(['ticket-description', 'ticket-comment'])('bounds %s by UTF-8 bytes on both sides', (target) => {
    const text = 'é'.repeat(TICKET_LIMITS.bodyBytes / 2);
    expect(normalizeRefinePromptRequest({ draft: text, target })).not.toBeNull();
    expect(normalizeRefinePromptRequest({ draft: `${text}a`, target })).toBeNull();
    expect(normalizeRefinePromptResponse({ success: true, refinedPrompt: text }, target)).not.toBeNull();
    expect(normalizeRefinePromptResponse({ success: true, refinedPrompt: `${text}a` }, target)).toBeNull();
    expect(normalizeRefinePromptRequest({ draft: '\uD800', target })).toBeNull();
    expect(normalizeRefinePromptResponse({ success: true, refinedPrompt: '\uD800' }, target)).toBeNull();
  });
  it('preserves request whitespace while rejecting blank drafts', () => {
    expect(normalizeRefinePromptRequest({ draft: '  improve this  ', target: 'prompt' })).toEqual({
      draft: '  improve this  ',
      target: 'prompt',
    });
    expect(normalizeRefinePromptRequest({ draft: ' \n\t ', target: 'prompt' })).toBeNull();
  });

  it('enforces the exact request ceiling', () => {
    expect(normalizeRefinePromptRequest({
      draft: 'x'.repeat(PROMPT_REFINEMENT_DRAFT_MAX_LENGTH),
      target: 'prompt',
    })).not.toBeNull();
    expect(normalizeRefinePromptRequest({
      draft: 'x'.repeat(PROMPT_REFINEMENT_DRAFT_MAX_LENGTH + 1),
      target: 'prompt',
    })).toBeNull();
    expect(normalizeRefinePromptRequest({
      draft: 'x'.repeat(PREAMBLE_CONTENT_MAX_LENGTH),
      target: 'snippet-template',
    })).not.toBeNull();
    expect(normalizeRefinePromptRequest({
      draft: 'x'.repeat(PREAMBLE_CONTENT_MAX_LENGTH + 1),
      target: 'snippet-template',
    })).toBeNull();
  });

  it('trims only response boundaries and enforces the exact output ceiling', () => {
    expect(normalizeRefinePromptResponse({
      success: true,
      refinedPrompt: '  first\n\nsecond  ',
    }, 'prompt')).toEqual({ success: true, refinedPrompt: 'first\n\nsecond' });
    expect(normalizeRefinePromptResponse({
      success: true,
      refinedPrompt: 'x'.repeat(PROMPT_REFINEMENT_OUTPUT_MAX_LENGTH),
    }, 'prompt')).not.toBeNull();
    expect(normalizeRefinePromptResponse({
      success: true,
      refinedPrompt: 'x'.repeat(PROMPT_REFINEMENT_OUTPUT_MAX_LENGTH + 1),
    }, 'prompt')).toBeNull();
    expect(normalizeRefinePromptResponse({
      success: true,
      refinedPrompt: 'x'.repeat(PREAMBLE_CONTENT_MAX_LENGTH),
    }, 'snippet-template')).not.toBeNull();
    expect(normalizeRefinePromptResponse({
      success: true,
      refinedPrompt: 'x'.repeat(PREAMBLE_CONTENT_MAX_LENGTH + 1),
    }, 'snippet-template')).toBeNull();
  });

  it('rejects malformed requests and responses', () => {
    expect(normalizeRefinePromptRequest(null)).toBeNull();
    expect(normalizeRefinePromptRequest({ draft: 42 })).toBeNull();
    expect(normalizeRefinePromptRequest({ draft: 'text' })).toBeNull();
    expect(normalizeRefinePromptRequest({ draft: 'text', target: 'unknown' })).toBeNull();
    expect(normalizeRefinePromptResponse(
      { success: false, refinedPrompt: 'text' },
      'prompt',
    )).toBeNull();
    expect(normalizeRefinePromptResponse(
      { success: true, refinedPrompt: '   ' },
      'prompt',
    )).toBeNull();
  });
});
