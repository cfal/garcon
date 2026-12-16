import { describe, expect, it } from 'bun:test';
import {
  garconScheduleActionContent, parseGarconScheduleAction,
  scheduledPromptLabel,
} from '../garcon-schedule.ts';
import { SCHEDULED_PROMPT_LABEL_MAX_LENGTH } from '../scheduled-prompts.ts';
import { parseScheduleDuration, parseScheduleInterval } from '../schedule-duration.ts';

describe('scheduled prompt label', () => {
  it('uses the first line of the prompt or of a schedule action body', () => {
    expect(scheduledPromptLabel('  Review the build  \r\nSecond line')).toBe('Review the build');
    expect(scheduledPromptLabel(garconScheduleActionContent('Review A & B\nSecond line'))).toBe('Review A & B');
    expect(scheduledPromptLabel('<garcon-schedule-action />')).toBe('');
    expect(scheduledPromptLabel('<garcon-schedule-action>\nMalformed &unknown;\n</garcon-schedule-action>'))
      .toBe('<garcon-schedule-action>');
  });

  it('bounds the label without leaving half of a surrogate pair', () => {
    expect(scheduledPromptLabel('x'.repeat(SCHEDULED_PROMPT_LABEL_MAX_LENGTH + 50)))
      .toBe('x'.repeat(SCHEDULED_PROMPT_LABEL_MAX_LENGTH));
    const bounded = scheduledPromptLabel(`${'x'.repeat(SCHEDULED_PROMPT_LABEL_MAX_LENGTH - 1)}\u{1F600} tail`);
    expect(bounded).toBe('x'.repeat(SCHEDULED_PROMPT_LABEL_MAX_LENGTH - 1));
  });
});

describe('scheduled prompt actions', () => {
  it('retains distinct delay and recurrence bounds', () => {
    expect(parseScheduleDuration('366d')).toEqual({ ok: false, error: 'too-long' });
    expect(parseScheduleInterval('366d')).toEqual({ ok: true, minutes: 366 * 1440 });
  });

  it('keeps escaped tags literal and frames empty and nonempty actions exactly', () => {
    expect(garconScheduleActionContent('')).toBe('<garcon-schedule-action />');
    expect(garconScheduleActionContent(' \n ')).toBe('<garcon-schedule-action />');
    const body = 'A & B < C\n</garcon-schedule-action>\n&amp;lt;';
    const action = garconScheduleActionContent(body);
    expect(action).toBe('<garcon-schedule-action>\nA &amp; B &lt; C\n&lt;/garcon-schedule-action&gt;\n&amp;amp;lt;\n</garcon-schedule-action>');
    expect(parseGarconScheduleAction(action)).toEqual({ body });
    expect(parseGarconScheduleAction('<garcon-schedule-action />')).toEqual({ body: '' });
    expect(parseGarconScheduleAction('<garcon-schedule-action><nested /></garcon-schedule-action>')).toBeNull();
    expect(parseGarconScheduleAction(`prefix ${action}`)).toBeNull();
    expect(parseGarconScheduleAction(garconScheduleActionContent('<garcon-get-chat-id />')))
      .toEqual({ body: '<garcon-get-chat-id />' });
  });
});
