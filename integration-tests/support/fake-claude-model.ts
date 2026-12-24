export const CLAUDE_SCRIPTED_THINKING_SIGNATURE = 'scripted-thinking-signature';

export type ClaudeScriptedBlock =
  | { readonly kind: 'text'; readonly text: string }
  | { readonly kind: 'thinking'; readonly thinking: string; readonly signature: string }
  | {
      readonly kind: 'tool_use';
      readonly id: string;
      readonly name: string;
      readonly input: Record<string, unknown>;
    };

export type ClaudeScriptedTurn =
  | ClaudeScriptedBlock[]
  | ((
      request: RecordedClaudeModelRequest,
    ) => ClaudeScriptedBlock[] | Promise<ClaudeScriptedBlock[]>);

export type ClaudeScriptedFault =
  | { readonly kind: 'http-error'; readonly status: number; readonly message: string }
  | { readonly kind: 'stream-error'; readonly message: string }
  | { readonly kind: 'truncated-stream' };

interface ClaudeStreamHolds {
  readonly holdEndUntil?: Promise<void>;
  readonly holdBlock?: { readonly index: number; readonly until: Promise<void> };
}

interface QueuedClaudeTurn extends ClaudeStreamHolds {
  readonly kind: 'turn';
  readonly turn: ClaudeScriptedTurn;
  readonly inputTokens: number;
  readonly requestId?: string;
}

export interface HeldClaudeTurn {
  readonly requested: Promise<RecordedClaudeModelRequest>;
  release(): void;
}

export interface RecordedClaudeModelRequest {
  readonly id: number;
  readonly body: Record<string, unknown>;
  readonly userTexts: readonly string[];
  readonly lastUserText: string;
  readonly toolResults: ReadonlyArray<{ toolUseId: string; content: string }>;
  readonly receivedAt: number;
}

export function claudeText(text: string): ClaudeScriptedBlock {
  return { kind: 'text', text };
}

export function claudeToolUse(
  id: string,
  name: string,
  input: Record<string, unknown>,
): ClaudeScriptedBlock {
  return { kind: 'tool_use', id, name, input };
}

export function claudeThinking(thinking: string): ClaudeScriptedBlock {
  return { kind: 'thinking', thinking, signature: CLAUDE_SCRIPTED_THINKING_SIGNATURE };
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function textFromContent(content: unknown): string {
  if (typeof content === 'string') return content;
  if (!Array.isArray(content)) return '';
  return content
    .filter((block): block is Record<string, unknown> =>
      isRecord(block) && block.type === 'text' && typeof block.text === 'string')
    .map((block) => String(block.text))
    .join('\n');
}

export function claudeModelInputText(request: Pick<RecordedClaudeModelRequest, 'body'>): string {
  if (!Array.isArray(request.body.messages)) return '';
  return request.body.messages.filter(isRecord).map((message) => {
    if (!Array.isArray(message.content)) return textFromContent(message.content);
    return message.content.filter(isRecord).map((block) => textFromContent(
      block.type === 'tool_result' ? block.content : [block],
    )).join('\n');
  }).join('\n');
}

function userTexts(body: Record<string, unknown>): string[] {
  if (!Array.isArray(body.messages)) return [];
  const texts: string[] = [];
  for (const message of body.messages) {
    if (!isRecord(message) || message.role !== 'user') continue;
    const text = textFromContent(message.content);
    if (text.length > 0) texts.push(text);
  }
  return texts;
}

function toolResults(
  body: Record<string, unknown>,
): Array<{ toolUseId: string; content: string }> {
  if (!Array.isArray(body.messages)) return [];
  const results: Array<{ toolUseId: string; content: string }> = [];
  for (const message of body.messages) {
    if (!isRecord(message) || !Array.isArray(message.content)) continue;
    for (const block of message.content) {
      if (!isRecord(block) || block.type !== 'tool_result') continue;
      if (typeof block.tool_use_id !== 'string') continue;
      results.push({
        toolUseId: block.tool_use_id,
        content: textFromContent(block.content),
      });
    }
  }
  return results;
}

interface SseEvent {
  event: string;
  data: Record<string, unknown>;
}

function blockEvents(block: ClaudeScriptedBlock, index: number): SseEvent[] {
  if (block.kind === 'text') {
    return [
      {
        event: 'content_block_start',
        data: {
          type: 'content_block_start',
          index,
          content_block: { type: 'text', text: '' },
        },
      },
      {
        event: 'content_block_delta',
        data: {
          type: 'content_block_delta',
          index,
          delta: { type: 'text_delta', text: block.text },
        },
      },
      { event: 'content_block_stop', data: { type: 'content_block_stop', index } },
    ];
  }
  if (block.kind === 'thinking') {
    return [
      {
        event: 'content_block_start',
        data: {
          type: 'content_block_start',
          index,
          content_block: { type: 'thinking', thinking: '' },
        },
      },
      ...(block.thinking === '' ? [] : [{
        event: 'content_block_delta',
        data: {
          type: 'content_block_delta',
          index,
          delta: { type: 'thinking_delta', thinking: block.thinking },
        },
      }]),
      {
        event: 'content_block_delta',
        data: {
          type: 'content_block_delta',
          index,
          delta: { type: 'signature_delta', signature: block.signature },
        },
      },
      { event: 'content_block_stop', data: { type: 'content_block_stop', index } },
    ];
  }
  return [
    {
      event: 'content_block_start',
      data: {
        type: 'content_block_start',
        index,
        content_block: { type: 'tool_use', id: block.id, name: block.name, input: {} },
      },
    },
    {
      event: 'content_block_delta',
      data: {
        type: 'content_block_delta',
        index,
        delta: { type: 'input_json_delta', partial_json: JSON.stringify(block.input) },
      },
    },
    { event: 'content_block_stop', data: { type: 'content_block_stop', index } },
  ];
}

function turnEvents(
  blocks: ClaudeScriptedBlock[],
  request: RecordedClaudeModelRequest,
  inputTokens = 42,
): SseEvent[] {
  const stopReason = blocks.some((block) => block.kind === 'tool_use') ? 'tool_use' : 'end_turn';
  return [
    {
      event: 'message_start',
      data: {
        type: 'message_start',
        message: {
          id: `msg_scripted_${request.id}`,
          type: 'message',
          role: 'assistant',
          model: String(request.body.model ?? 'scripted'),
          content: [],
          stop_reason: null,
          stop_sequence: null,
          usage: {
            input_tokens: inputTokens,
            cache_creation_input_tokens: 0,
            cache_read_input_tokens: 0,
            output_tokens: 1,
          },
        },
      },
    },
    ...blocks.flatMap((block, index) => blockEvents(block, index)),
    {
      event: 'message_delta',
      data: {
        type: 'message_delta',
        delta: { stop_reason: stopReason, stop_sequence: null },
        usage: { output_tokens: 7 },
      },
    },
    { event: 'message_stop', data: { type: 'message_stop' } },
  ];
}

function sseResponse(
  events: SseEvent[],
  { holdEndUntil, holdBlock }: ClaudeStreamHolds = {},
  requestId?: string,
): Response {
  const encoder = new TextEncoder();
  let cancelled = false;
  return new Response(new ReadableStream<Uint8Array>({
    async start(controller) {
      for (const event of events) {
        if (holdBlock && event.event === 'content_block_start' && event.data.index === holdBlock.index) {
          await holdBlock.until;
        }
        if (holdEndUntil && event.event === 'message_delta') await holdEndUntil;
        if (cancelled) return;
        controller.enqueue(encoder.encode(
          `event: ${event.event}\ndata: ${JSON.stringify(event.data)}\n\n`,
        ));
      }
      controller.close();
    },
    cancel() { cancelled = true; },
  }), {
    status: 200,
    headers: {
      'cache-control': 'no-cache',
      'content-type': 'text/event-stream; charset=utf-8',
      ...(requestId ? { 'request-id': requestId } : {}),
    },
  });
}

function errorEvents(message: string): SseEvent[] {
  return [{
    event: 'error',
    data: { type: 'error', error: { type: 'api_error', message } },
  }];
}

export class FakeClaudeModel {
  readonly #server: Bun.Server<undefined>;
  readonly #turns: Array<QueuedClaudeTurn | ClaudeScriptedFault> = [];
  readonly #requests: RecordedClaudeModelRequest[] = [];
  readonly #issues: string[] = [];
  readonly #otherRequests: string[] = [];
  readonly #pendingReleases = new Set<() => void>();
  #requestId = 0;
  #stopped = false;

  private constructor() {
    this.#server = Bun.serve({
      hostname: '0.0.0.0',
      port: 0,
      idleTimeout: 0,
      fetch: (request) => this.#handleRequest(request),
    });
  }

  static start(): FakeClaudeModel {
    return new FakeClaudeModel();
  }

  get baseUrl(): string {
    return `http://127.0.0.1:${this.#server.port}`;
  }

  scriptTurn(
    turn: ClaudeScriptedTurn,
    { inputTokens = 42, requestId, ...holds }:
      ClaudeStreamHolds & { inputTokens?: number; requestId?: string } = {},
  ): void {
    this.#turns.push({ kind: 'turn', turn, inputTokens, requestId, ...holds });
  }

  scriptHeldTurn(turn: ClaudeScriptedTurn): HeldClaudeTurn {
    let resolveRequested!: (request: RecordedClaudeModelRequest) => void;
    const requested = new Promise<RecordedClaudeModelRequest>((resolve) => {
      resolveRequested = resolve;
    });
    let releaseGate!: () => void;
    const gate = new Promise<void>((resolve) => {
      releaseGate = resolve;
    });
    let released = false;
    const release = () => {
      if (released) return;
      released = true;
      this.#pendingReleases.delete(release);
      releaseGate();
    };
    this.#pendingReleases.add(release);
    this.scriptTurn(async (request) => {
      resolveRequested(request);
      await gate;
      return typeof turn === 'function' ? turn(request) : turn;
    });
    return { requested, release };
  }

  scriptFault(fault: ClaudeScriptedFault): void {
    this.#turns.push(fault);
  }

  requests(): readonly RecordedClaudeModelRequest[] {
    return this.#requests.slice();
  }

  markRequests(): number {
    return this.#requests.length;
  }

  requestsSince(index: number): readonly RecordedClaudeModelRequest[] {
    return this.#requests.slice(index);
  }

  otherRequests(): readonly string[] {
    return this.#otherRequests.slice();
  }

  issues(): readonly string[] {
    return this.#issues.slice();
  }

  reset(): void {
    this.#turns.length = 0;
    this.#issues.length = 0;
    for (const release of [...this.#pendingReleases]) release();
  }

  assertSettled(): void {
    const problems = [
      ...this.#issues,
      ...(this.#turns.length > 0
        ? [`${this.#turns.length} scripted turn(s) were never requested`]
        : []),
    ];
    if (problems.length > 0) {
      throw new Error(`Fake Claude model was not settled:\n${problems.join('\n')}`);
    }
  }

  stop(): void {
    if (this.#stopped) return;
    this.#stopped = true;
    for (const release of [...this.#pendingReleases]) release();
    this.#server.stop(true);
  }

  async #handleRequest(request: Request): Promise<Response> {
    const url = new URL(request.url);
    if (request.method === 'POST' && url.pathname === '/v1/messages/count_tokens') {
      this.#otherRequests.push(`${request.method} ${url.pathname}`);
      return Response.json({ input_tokens: 100 });
    }
    if (request.method !== 'POST' || url.pathname !== '/v1/messages') {
      this.#otherRequests.push(`${request.method} ${url.pathname}`);
      return Response.json({ error: { type: 'not_found_error', message: 'unsupported path' } }, {
        status: 404,
      });
    }
    let body: unknown;
    try {
      body = await request.json();
    } catch {
      this.#issues.push('Messages request body was not valid JSON');
      return sseResponse(errorEvents('invalid request body'));
    }
    if (!isRecord(body)) {
      this.#issues.push('Messages request body was not an object');
      return sseResponse(errorEvents('invalid request body'));
    }
    if (body.max_tokens === 1 && body.stream !== true) {
      this.#otherRequests.push('POST /v1/messages (token count)');
      return Response.json({
        id: 'msg_scripted_token_count',
        type: 'message',
        role: 'assistant',
        model: body.model,
        content: [{ type: 'text', text: 'x' }],
        stop_reason: 'max_tokens',
        stop_sequence: null,
        usage: { input_tokens: 100, output_tokens: 1 },
      });
    }
    const recordedUserTexts = userTexts(body);
    const recorded: RecordedClaudeModelRequest = {
      id: ++this.#requestId,
      body,
      userTexts: recordedUserTexts,
      lastUserText: recordedUserTexts.at(-1) ?? '',
      toolResults: toolResults(body),
      receivedAt: Date.now(),
    };
    this.#requests.push(recorded);
    const queuedTurn = this.#turns.shift();
    if (!queuedTurn) {
      this.#issues.push(
        `Request ${recorded.id} arrived with no scripted turn (lastUserText: ${JSON.stringify(recorded.lastUserText)})`,
      );
      return sseResponse(errorEvents('no scripted turn available'));
    }
    if (queuedTurn.kind !== 'turn') {
      if (queuedTurn.kind === 'http-error') {
        return Response.json({
          error: { type: 'api_error', message: queuedTurn.message },
        }, { status: queuedTurn.status });
      }
      if (queuedTurn.kind === 'stream-error') {
        return sseResponse(errorEvents(queuedTurn.message));
      }
      return sseResponse(turnEvents([], recorded).slice(0, 1));
    }
    const blocks = typeof queuedTurn.turn === 'function'
      ? await queuedTurn.turn(recorded)
      : queuedTurn.turn;
    return sseResponse(
      turnEvents(blocks, recorded, queuedTurn.inputTokens),
      queuedTurn,
      queuedTurn.requestId,
    );
  }
}
