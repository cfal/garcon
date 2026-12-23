import { expect, test } from 'bun:test';
import {
  CLAUDE_SCRIPTED_THINKING_SIGNATURE,
  claudeModelInputText,
  claudeText,
  claudeThinking,
  FakeClaudeModel,
} from '../../support/fake-claude-model.js';

test('reads ordered model input across user, tool-result, and system messages', () => {
  expect(claudeModelInputText({ body: { messages: [
    { role: 'user', content: 'Synthetic input' },
    { role: 'assistant', content: [{ type: 'tool_use', id: 'synthetic-tool' }] },
    { role: 'user', content: [
      { type: 'tool_result', tool_use_id: 'synthetic-tool', content: [
        { type: 'text', text: 'Synthetic tool output' },
        { type: 'image', source: { data: 'excluded-image-data' } },
      ] },
      { type: 'text', text: 'Synthetic inline guidance' },
    ] },
    { role: 'system', content: [{ type: 'text', text: 'Synthetic system guidance' }] },
  ] } })).toBe([
    'Synthetic input',
    '',
    'Synthetic tool output',
    'Synthetic inline guidance',
    'Synthetic system guidance',
  ].join('\n'));
  expect(claudeModelInputText({ body: {} })).toBe('');
});

type StreamedDelta =
  | { readonly type: 'text_delta'; readonly text: string }
  | { readonly type: 'thinking_delta'; readonly thinking: string }
  | { readonly type: 'signature_delta'; readonly signature: string };

interface StreamedEvent {
  readonly type: string;
  readonly delta?: StreamedDelta;
}

async function streamTurn(model: FakeClaudeModel): Promise<{ requestId: string | null; events: StreamedEvent[] }> {
  const response = await fetch(`${model.baseUrl}/v1/messages`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({
      model: 'synthetic',
      max_tokens: 16,
      stream: true,
      messages: [{ role: 'user', content: 'Synthetic prompt' }],
    }),
  });
  const events = (await response.text()).split('\n\n')
    .filter((frame) => frame !== '')
    .map((frame) => JSON.parse(frame.slice(frame.indexOf('data:') + 'data:'.length)) as StreamedEvent);
  return { requestId: response.headers.get('request-id'), events };
}

test('streams signed thinking blocks and the optional request ID', async () => {
  const model = FakeClaudeModel.start();
  try {
    model.scriptTurn([claudeThinking(''), claudeThinking('Synthetic progress note')], { requestId: 'req_synthetic_1' });
    model.scriptTurn([claudeText('Synthetic answer')]);

    const first = await streamTurn(model);
    expect(first.requestId).toBe('req_synthetic_1');
    expect(first.events.map((event) => [event.type, event.delta?.type ?? null])).toEqual([
      ['message_start', null],
      ['content_block_start', null],
      ['content_block_delta', 'signature_delta'],
      ['content_block_stop', null],
      ['content_block_start', null],
      ['content_block_delta', 'thinking_delta'],
      ['content_block_delta', 'signature_delta'],
      ['content_block_stop', null],
      ['message_delta', null],
      ['message_stop', null],
    ]);
    expect(first.events[2]?.delta).toEqual({ type: 'signature_delta', signature: CLAUDE_SCRIPTED_THINKING_SIGNATURE });
    expect(first.events[5]?.delta).toEqual({ type: 'thinking_delta', thinking: 'Synthetic progress note' });
    expect(first.events[6]?.delta).toEqual({ type: 'signature_delta', signature: CLAUDE_SCRIPTED_THINKING_SIGNATURE });

    const second = await streamTurn(model);
    expect(second.requestId).toBeNull();
    expect(second.events.map((event) => event.delta?.type ?? null))
      .toEqual([null, null, 'text_delta', null, null, null]);
    model.assertSettled();
  } finally {
    model.stop();
  }
});
