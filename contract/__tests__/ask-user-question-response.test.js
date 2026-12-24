import { describe, expect, it } from 'bun:test';
import { normalizeAskUserQuestionDecisionResponse, ASK_USER_QUESTION_TEXT_MAX_BYTES, ASK_USER_QUESTION_RESPONSE_MAX_BYTES } from '../ask-user-question-response.ts';
import {
  AskUserQuestionToolUseMessage,
  parseChatMessage,
} from '../chat-types.ts';

const TIMESTAMP = '2026-09-08T00:00:00.000Z';

describe('free-text question answers', () => {
  const tool = new AskUserQuestionToolUseMessage(TIMESTAMP, 'question', undefined, [
    {
      id: 'detail',
      prompt: 'Which detail?',
      options: [{ id: 'preset', label: 'Preset' }],
      allowFreeText: true,
    },
  ]);
  const response = (text, selectedOptionIds = []) => ({
    type: 'ask-user-question-response',
    outcome: 'answered',
    answers: [{ questionId: 'detail', selectedOptionIds, text }],
  });

  it('preserves exact text, bounds UTF-8, and rejects malformed text', () => {
    expect(normalizeAskUserQuestionDecisionResponse(response('  Custom detail  '))).toEqual(response('  Custom detail  '));
    for (const text of [
      '',
      '   ',
      '\ud800',
      'a'.repeat(ASK_USER_QUESTION_TEXT_MAX_BYTES + 1),
      '\u00e9'.repeat(ASK_USER_QUESTION_TEXT_MAX_BYTES),
    ]) {
      expect(normalizeAskUserQuestionDecisionResponse(response(text))).toBeNull();
    }
  });

  it.each(['x', '\u00e9'])('accepts the exact UTF-8 text limit and rejects one more character: %s', (character) => {
    const text = character.repeat(ASK_USER_QUESTION_TEXT_MAX_BYTES / Buffer.byteLength(character));
    for (const selections of [[], ['preset']]) {
      expect(normalizeAskUserQuestionDecisionResponse(response(text, selections)))
        .toEqual(response(text, selections));
      expect(normalizeAskUserQuestionDecisionResponse(response(text + character, selections))).toBeNull();
    }
  });

  it('bounds the complete encoded response even when every answer fits its individual limit', () => {
    const answer = {
      type: 'ask-user-question-response',
      outcome: 'answered',
      answers: Array.from({ length: 4 }, (_, index) => ({
        questionId: `question-${index}`,
        selectedOptionIds: [],
        text: index < 3 ? 'x'.repeat(ASK_USER_QUESTION_TEXT_MAX_BYTES) : '',
      })),
    };
    const remaining = ASK_USER_QUESTION_RESPONSE_MAX_BYTES - Buffer.byteLength(JSON.stringify(answer));
    answer.answers[3].text = 'x'.repeat(remaining);
    expect(Buffer.byteLength(JSON.stringify(answer))).toBe(ASK_USER_QUESTION_RESPONSE_MAX_BYTES);
    expect(normalizeAskUserQuestionDecisionResponse(answer)).toEqual(answer);

    answer.answers[3].text += 'x';
    expect(answer.answers.every(({ text }) => Buffer.byteLength(text) <= ASK_USER_QUESTION_TEXT_MAX_BYTES)).toBe(true);
    expect(normalizeAskUserQuestionDecisionResponse(answer)).toBeNull();
  });

  it('counts JSON escaping toward the response bound, not just raw text bytes', () => {
    const text = 'x' + '\u0001'.repeat(ASK_USER_QUESTION_TEXT_MAX_BYTES - 1);
    expect(Buffer.byteLength(text)).toBe(ASK_USER_QUESTION_TEXT_MAX_BYTES);
    expect(Buffer.byteLength(JSON.stringify(response(text)))).toBeGreaterThan(ASK_USER_QUESTION_RESPONSE_MAX_BYTES);
    expect(normalizeAskUserQuestionDecisionResponse(response(text))).toBeNull();
  });

  it('round-trips the opt-in notes capability and preserves selections with exact text', () => {
    const notesTool = new AskUserQuestionToolUseMessage(TIMESTAMP, 'notes', undefined, [
      { ...tool.questions[0], allowFreeText: false, allowNotes: true },
    ]);
    const decoded = parseChatMessage(JSON.parse(JSON.stringify(notesTool)));
    expect(decoded.questions[0].allowNotes).toBe(true);
    const answer = response('  Only for tests\nKeep the default.  ', ['preset']);
    expect(normalizeAskUserQuestionDecisionResponse(answer)).toEqual(answer);
    for (const text of ['', '\ud800', 'x'.repeat(ASK_USER_QUESTION_TEXT_MAX_BYTES + 1)]) {
      expect(normalizeAskUserQuestionDecisionResponse(response(text, ['preset']))).toBeNull();
    }
  });
});
