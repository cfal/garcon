import type {
  CodexJsonlNormalizationContext,
  CodexJsonlNormalizationResult,
} from './history-normalizer.js';
import { normalizeCodexJsonlEntry } from './history-normalizer.js';
import { ExecToolUseMessage, type AskUserQuestionPrompt } from '@garcon/contract/chat-types';
import { codexHistoricalQuestionResult } from './user-input.js';
import {
  codexCodeModeResultToolId,
  createCodexCodeModeBashMessages,
  projectCodexCodeModeCommands,
  rememberCodexCodeModeResult,
} from './code-mode-command-projection.js';

const MAX_PENDING_CALLS = 10_000;

export class LegacyCodexProjection {
  readonly #hiddenWaitCallIds = new Set<string>();
  readonly #questionCalls = new Map<string, readonly AskUserQuestionPrompt[]>();
  readonly #asyncQuestionCalls = new Set<string>();
  readonly #codeModeResultToolIds = new Map<string, string>();

  project(
    entry: Record<string, unknown>,
    context: CodexJsonlNormalizationContext,
  ): CodexJsonlNormalizationResult | null {
    const payload = entry.type === 'response_item' ? record(entry.payload) : null;
    const callId = string(payload?.call_id);
    if (callId && (payload?.type === 'function_call' || payload?.type === 'custom_tool_call')) {
      this.#questionCalls.delete(callId);
      this.#asyncQuestionCalls.delete(callId);
      if (payload.type === 'function_call' && payload.name === 'request_user_input_async') {
        this.#asyncQuestionCalls.add(callId);
        if (this.#asyncQuestionCalls.size > MAX_PENDING_CALLS) {
          this.#asyncQuestionCalls.delete(this.#asyncQuestionCalls.values().next().value!);
        }
        return emptyResult();
      }
      if (payload.type === 'function_call' && payload.name === 'request_user_input') {
        const normalized = normalizeCodexJsonlEntry(entry, context);
        const tool = normalized?.canonical[0];
        this.#questionCalls.set(callId, tool?.type === 'ask-user-question-tool-use' ? tool.questions : []);
        if (this.#questionCalls.size > MAX_PENDING_CALLS) {
          this.#questionCalls.delete(this.#questionCalls.keys().next().value!);
        }
        return normalized;
      }
    }
    if (isHiddenCodeModeWaitCall(payload)) {
      this.#rememberHiddenWait(payload.call_id);
      return emptyResult();
    }
    if (isToolOutput(payload)) {
      if (callId && this.#asyncQuestionCalls.delete(callId)) {
        const acknowledgement = parseArguments(payload?.output);
        if (acknowledgement.accepted === true && Object.keys(acknowledgement).length === 1) return emptyResult();
      }
      if (callId && this.#hiddenWaitCallIds.delete(callId)) return emptyResult();
      const questions = callId ? this.#questionCalls.get(callId) : undefined;
      if (callId && questions) {
        this.#questionCalls.delete(callId);
        const normalized = normalizeCodexJsonlEntry(entry, context);
        const questionResult = codexHistoricalQuestionResult(payload?.output, questions);
        for (const message of normalized?.canonical ?? []) {
          if (message.type !== 'tool-result') continue;
          message.isError = questionResult === null;
          if (questionResult) message.content = { ...message.content, toolUseResult: questionResult };
        }
        return normalized;
      }
      const resultToolId = callId ? this.#codeModeResultToolIds.get(callId) : undefined;
      if (callId && resultToolId) {
        this.#codeModeResultToolIds.delete(callId);
        return normalizeCodexJsonlEntry({
          ...entry,
          payload: { ...payload, call_id: resultToolId },
        }, context);
      }
    }
    if (isCodeModeExecCall(payload)) {
      const normalized = normalizeCodexJsonlEntry(entry, context);
      const projection = projectCodexCodeModeCommands(payload.input);
      if (!normalized || !projection) return normalized;
      const outerMessage = normalized.canonical[0];
      if (normalized.canonical.length !== 1 || !(outerMessage instanceof ExecToolUseMessage)) {
        return normalized;
      }
      rememberCodexCodeModeResult(
        this.#codeModeResultToolIds,
        payload.call_id,
        codexCodeModeResultToolId(payload.call_id, projection),
      );
      return {
        ...normalized,
        canonical: createCodexCodeModeBashMessages(
          outerMessage.timestamp,
          payload.call_id,
          projection,
        ),
      };
    }
    return normalizeCodexJsonlEntry(entry, context);
  }

  #rememberHiddenWait(callId: string): void {
    this.#hiddenWaitCallIds.add(callId);
    if (this.#hiddenWaitCallIds.size <= MAX_PENDING_CALLS) return;
    const oldest = this.#hiddenWaitCallIds.values().next().value;
    if (oldest) this.#hiddenWaitCallIds.delete(oldest);
  }
}

function isCodeModeExecCall(
  payload: Record<string, unknown> | null,
): payload is Record<string, unknown> & { call_id: string; input: string } {
  return payload?.type === 'custom_tool_call'
    && payload.name === 'exec'
    && Boolean(string(payload.call_id))
    && typeof payload.input === 'string';
}

function isHiddenCodeModeWaitCall(
  payload: Record<string, unknown> | null,
): payload is Record<string, unknown> & { call_id: string } {
  const callId = string(payload?.call_id);
  if (!callId) return false;
  if (payload?.type !== 'function_call' || payload.name !== 'wait') return false;
  const argumentsValue = parseArguments(payload.arguments);
  return typeof argumentsValue.cell_id === 'string' && argumentsValue.cell_id.trim().length > 0;
}

function isToolOutput(payload: Record<string, unknown> | null): boolean {
  return payload?.type === 'custom_tool_call_output'
    || payload?.type === 'function_call_output';
}

function parseArguments(value: unknown): Record<string, unknown> {
  if (typeof value === 'string') {
    try {
      return record(JSON.parse(value)) ?? {};
    } catch {
      return {};
    }
  }
  return record(value) ?? {};
}

function record(value: unknown): Record<string, unknown> | null {
  return value && typeof value === 'object' && !Array.isArray(value)
    ? value as Record<string, unknown>
    : null;
}

function string(value: unknown): string | null {
  return typeof value === 'string' && value ? value : null;
}

function emptyResult(): CodexJsonlNormalizationResult {
  return {
    canonical: [],
    fallbackUser: [],
    fallbackAssistant: [],
    fallbackThinking: [],
    isCanonicalUser: false,
    isCanonicalAssistant: false,
    isCanonicalThinking: false,
  };
}
