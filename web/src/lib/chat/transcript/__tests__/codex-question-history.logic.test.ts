import { describe, expect, test } from 'vitest';
import { AskUserQuestionToolUseMessage, ToolResultMessage } from '$shared/chat-types';
import { historicalAskUserQuestion } from '../ask-user-question-history.js';

const timestamp = '2026-01-01T00:00:00.000Z';
const tool = new AskUserQuestionToolUseMessage(timestamp, 'call-history', undefined, [{
  id: 'mode', header: 'Mode', prompt: 'Which mode?',
  allowFreeText: true, allowNotes: true, isSecret: false,
  options: [{ id: 'option-0', label: 'Fast' }, { id: 'option-1', label: 'Careful' }],
}]);

function reconstruct(content: Record<string, unknown>, isError = false) {
  const result = new ToolResultMessage(timestamp, tool.toolId, content, isError);
  return historicalAskUserQuestion(tool, result).terminal;
}

function answered(raw: string[], answers: string[], text?: string) {
  return reconstruct({
    answers: { mode: { answers: raw } },
    toolUseResult: { answers: { mode: answers }, textAnswers: text === undefined ? {} : { mode: text } },
  });
}

describe('Codex question history round-trip', () => {
  test.each(['option-0', 'option-1', 'request_user_input was cancelled'])(
    'preserves native free text verbatim: %s', (text) => {
      const terminal = answered([text], [text]);
      expect(terminal.selectedQuestionOptions).toEqual({});
      expect(terminal.questionTextAnswers).toEqual({ mode: text });
    },
  );

  test('reconstructs selected options through native labels', () => {
    const terminal = answered(['Careful'], ['Careful']);
    expect(terminal.selectedQuestionOptions).toEqual({ mode: ['option-1'] });
    expect(terminal.questionTextAnswers).toEqual({});
  });

  test('shows a skipped native result without a raw JSON reason', () => {
    expect(reconstruct({ answers: {}, toolUseResult: { answers: {}, textAnswers: {} } }))
      .toMatchObject({ allowed: false, reason: 'User skipped question' });
  });

  test('round-trips selected options and notes without converting them to Other', () => {
    const text = '  Only tests\nKeep defaults.  ';
    const terminal = answered(['Careful', `user_note: ${text}`], ['Careful'], text);
    expect(terminal.selectedQuestionOptions).toEqual({ mode: ['option-1'] });
    expect(terminal.questionTextAnswers).toEqual({ mode: text });
  });

  const tuiAnswers: { values: string[]; answers: string[]; selected: Record<string, string[]>; text: string }[] = [
    { values: ['Careful', 'user_note: Only tests'], answers: ['Careful'], selected: { mode: ['option-1'] }, text: 'Only tests' },
    { values: ['None of the above', 'user_note: Fast'], answers: [], selected: {}, text: 'Fast' },
  ];
  test.each(tuiAnswers)('imports TUI options and Other notes: $values', ({ values, answers, selected, text }) => {
    const terminal = answered(values, answers, text);
    expect(terminal.selectedQuestionOptions).toEqual(selected);
    expect(terminal.questionTextAnswers).toEqual({ mode: text });
  });

  test('shows a native argument failure as unanswered with its reason', () => {
    const reason = 'failed to parse function arguments: missing field `header`';
    expect(reconstruct({ raw: reason }, true)).toMatchObject({ allowed: false, reason });
  });
});
