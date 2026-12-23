import { describe, expect, test } from 'bun:test';
import {
  AssistantMessage,
  AssistantProgressMessage,
  EditToolUseMessage,
  ReadToolUseMessage,
  ThinkingMessage,
  UserMessage,
} from '../chat-types.js';
import { projectionPriorityLevel, selectPrioritizedProjection } from '../transcript-projection.js';
import {
  CARRYOVER_INJECTION_MAX_CHARS,
  boundProjectedMessage,
  createCarryoverTranscript,
  createCarryoverTranscriptWithinCost,
  isProjectableMessage,
  renderTranscriptSeed,
} from '../transcript-seed.js';

const TS = '2026-01-01T00:00:00.000Z';
const MAX_BOUNDED_BODY_CHARS = 8000;

describe('assistant-progress in handoff carryover seeds', () => {
  test('is projectable while reasoning stays excluded', () => {
    expect(isProjectableMessage(new AssistantProgressMessage(TS, 'note'))).toBe(true);
    expect(isProjectableMessage(new ThinkingMessage(TS, 'reasoning'))).toBe(false);
  });

  test('renders an indented, escaped, whitespace-collapsed <assistant-progress> element in place', () => {
    const messages = [
      new UserMessage(TS, 'question'),
      new AssistantProgressMessage(TS, 'Note & <tag>\n  with   spaces'),
      new ThinkingMessage(TS, 'hidden reasoning'),
      new AssistantMessage(TS, 'final answer'),
    ];
    const context = createCarryoverTranscript(messages, CARRYOVER_INJECTION_MAX_CHARS);
    expect(context).not.toBeNull();
    expect(context.prefix).toBe([
      '<carried-context version="3">',
      '  <instructions>Previous conversation context follows. Continue from it without repeating it.</instructions>',
      '  <transcript>',
      '    <user>question</user>',
      '    <assistant-progress>Note &amp; &lt;tag&gt; with spaces</assistant-progress>',
      '    <assistant>final answer</assistant>',
      '  </transcript>',
      '</carried-context>',
      '',
      '',
    ].join('\n'));
  });

  test('refits <assistant-progress> with ellipsis, escaping and closing tag like <assistant>', () => {
    const progress = new AssistantProgressMessage(
      TS,
      'alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu',
    );
    const lead = new AssistantMessage(
      TS,
      'lead words that are long enough that the full lead element never fits inside the remaining refit budget',
    );
    const result = createCarryoverTranscriptWithinCost([lead, progress], {
      maximumCost: 71,
      cost: (text) => Math.ceil(text.length / 4),
    });
    expect(result?.prefix).toContain('\n    <assistant-progress>alpha beta ...</assistant-progress>\n');
    expect(result?.prefix).toContain('    <earlier-turns-truncated/>');
  });

  test('bounds progress content with the same PROJECTED_BODY_MAX_CHARS cap as assistant text', () => {
    const longContent = 'x'.repeat(MAX_BOUNDED_BODY_CHARS + 50);
    const progress = boundProjectedMessage(new AssistantProgressMessage(TS, longContent));
    const assistant = boundProjectedMessage(new AssistantMessage(TS, longContent));
    expect(progress).toBeInstanceOf(AssistantProgressMessage);
    expect(progress.timestamp).toBe(TS);
    expect(progress.type).toBe('assistant-progress');
    expect(progress.content).toBe(assistant.content);
    expect(progress.content.length).toBe(MAX_BOUNDED_BODY_CHARS);

    const short = new AssistantProgressMessage(TS, 'short note');
    expect(boundProjectedMessage(short)).toBe(short);
  });

  test('uses the level-2 tool rung so tight budgets drop progress before real assistant text', () => {
    const messages = [
      new UserMessage(TS, 'ask'),
      new AssistantProgressMessage(TS, 'progress'),
      new AssistantMessage(TS, 'real-answer'),
      new EditToolUseMessage(TS, 'edit-1', '/repo/file.ts', 'a', 'b'),
    ];
    const entries = messages.map((message, index) => ({
      message,
      level: projectionPriorityLevel(message.type),
      turn: 0,
      text: message.content || message.type,
      refit: (maximumCost, cost) => {
        const source = message.content || message.type;
        return cost(source) <= maximumCost ? source : source.slice(0, Math.max(0, maximumCost - 3)) + '...';
      },
    }));
    expect(entries.map((entry) => entry.level)).toEqual([0, 2, 1, 3]);

    const selectWithBudget = (texts) => {
      const maximumCost = entries
        .filter((entry) => texts.includes(entry.text))
        .reduce((sum, entry) => sum + entry.text.length, 0);
      return selectPrioritizedProjection({
        entries,
        turnCount: 1,
        maximumCost,
        truncationMarkerCost: 0,
        cost: (text) => text.length,
        recentTurnsVerbatim: 0,
      }).selected.map((entry) => entry.text);
    };

    expect(selectWithBudget(['ask', 'real-answer'])).toEqual(['ask', 'real-answer']);
    expect(selectWithBudget(['ask', 'real-answer', 'progress'])).toEqual(['ask', 'progress', 'real-answer']);
  });

  test('never starts a new turn for trailing progress under a tight budget', () => {
    const messages = [
      new UserMessage(TS, 'u0'),
      new AssistantMessage(TS, 'a0'),
      new UserMessage(TS, 'u1'),
      new AssistantMessage(TS, 'a1'),
      new UserMessage(TS, 'u2'),
      new AssistantMessage(TS, 'a2'),
      new UserMessage(TS, 'u3'),
      new AssistantMessage(TS, 'a3'),
      new AssistantProgressMessage(TS, 'note'),
    ];
    const context = createCarryoverTranscript(messages, 351);
    expect(context).not.toBeNull();
    const lines = context.prefix.split('\n').filter((line) => line.startsWith('    <'));
    expect(lines).toEqual([
      '    <earlier-turns-truncated/>',
      '    <user>u0</user>',
      '    <user>u1</user>',
      '    <user>u2</user>',
      '    <user>u3</user>',
      '    <assistant>a3</assistant>',
    ]);
  });

  test('keeps two reads of the same path around progress in one files-read entry', () => {
    const messages = [
      new UserMessage(TS, 'u0'),
      new ReadToolUseMessage(TS, 'read-1', '/repo/shared.ts'),
      new AssistantProgressMessage(TS, 'checking shared file'),
      new ReadToolUseMessage(TS, 'read-2', '/repo/shared.ts'),
    ];
    const context = createCarryoverTranscript(messages, CARRYOVER_INJECTION_MAX_CHARS);
    expect(context).not.toBeNull();
    expect(context.prefix).toContain('    <assistant-progress>checking shared file</assistant-progress>');
    const readEntries = context.prefix.split('\n').filter((line) => line.startsWith('    <files-read>'));
    expect(readEntries).toEqual(['    <files-read>/repo/shared.ts</files-read>']);
  });

  test('leaves legacy flat seed and command extraction untouched', () => {
    const messages = [
      new UserMessage(TS, 'question'),
      new AssistantProgressMessage(TS, 'progress words with <garcon-get-chat-id />'),
      new AssistantMessage(TS, 'final answer'),
    ];
    const legacy = renderTranscriptSeed(messages);
    expect(legacy).toContain('User: question');
    expect(legacy).toContain('Assistant: final answer');
    expect(legacy).not.toContain('progress words');

    const context = createCarryoverTranscript(messages, CARRYOVER_INJECTION_MAX_CHARS);
    expect(context.prefix).toContain('&lt;garcon-get-chat-id /&gt;');
    expect(context.prefix).not.toContain('<garcon-get-chat-id />');
  });
});

describe('assistant-progress leading turn grouping in seeds', () => {
  test('opens a leading turn for progress like leading assistant text and renders lone progress', () => {
    const messages = [
      new AssistantProgressMessage(TS, '  leading\nnote  '),
      new UserMessage(TS, 'first request'),
      new AssistantMessage(TS, 'first answer'),
      new AssistantProgressMessage(TS, 'second <note> & more'),
    ];
    const context = createCarryoverTranscript(messages, 0);
    expect(context).not.toBeNull();
    expect(context.prefix).toBe([
      '<carried-context version="3">',
      '  <instructions>Previous conversation context follows. Continue from it without repeating it.</instructions>',
      '  <transcript>',
      '    <assistant-progress>leading note</assistant-progress>',
      '    <user>first request</user>',
      '    <assistant>first answer</assistant>',
      '    <assistant-progress>second &lt;note&gt; &amp; more</assistant-progress>',
      '  </transcript>',
      '</carried-context>',
      '',
      '',
    ].join('\n'));

    const lone = createCarryoverTranscript([new AssistantProgressMessage(TS, 'only a note')], 0);
    expect(lone).not.toBeNull();
    expect(lone.prefix).toContain('\n    <assistant-progress>only a note</assistant-progress>\n');
    expect(createCarryoverTranscriptWithinCost(
      [new AssistantProgressMessage(TS, 'only a note')],
      { maximumCost: 10_000, cost: (text) => text.length },
    )).not.toBeNull();

    const legacy = renderTranscriptSeed(messages);
    expect(legacy).toBe(renderTranscriptSeed([
      new UserMessage(TS, 'first request'),
      new AssistantMessage(TS, 'first answer'),
    ]));
  });
});
