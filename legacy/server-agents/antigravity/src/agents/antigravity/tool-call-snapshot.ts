import { isDeepStrictEqual } from 'node:util';
import { ToolResultMessage, type ToolUseChatMessage } from '@garcon/contract/chat-types';
import { isRecord } from '@garcon/contract/json';
import { toolResultTextPart } from '@garcon/contract/tool-result-content';
import { asObject, asString } from '@garcon/server-agent-common/acp/event-converter';
import { planOrScheduleResult } from './plan-schedule-result.js';
import { prefersReportContent, rawOutputText } from './report-text.js';
import {
  antigravityMcpArguments,
  antigravityToolName,
  antigravityToolResultText,
  reportsPlanOrSchedule,
  type AntigravityToolCall,
} from './tool-use-converter.js';

export interface TrackedCall extends AntigravityToolCall {
  readonly rawOutput?: unknown;
  readonly content?: readonly Record<string, unknown>[];
  readonly contentIsNewer: boolean;
  readonly reportContentIsNewer: boolean;
}

function isAgentWork(name: string | null): boolean {
  return name === 'manage_task' || name === 'update_steps' || name === 'send_message';
}

function isStructuredOutput(raw: unknown): boolean {
  if (raw == null || typeof raw === 'string') return false;
  if (typeof raw !== 'object' || Array.isArray(raw)) return true;
  return Object.entries(raw).some(([key, value]) => key !== 'output' || typeof value !== 'string');
}

function joinBlockText(blocks: readonly Record<string, unknown>[]): string {
  return blocks.map(block => asString(asObject(block.content).text)).filter(Boolean).join('\n');
}

function withoutOutputEchoes(blocks: readonly Record<string, unknown>[], output: string): readonly Record<string, unknown>[] {
  if (!output || !blocks.length) return blocks;
  const trimmed = output.trim();
  return blocks.filter(block => {
    const part = toolResultTextPart(block);
    if (!part) return true;
    if (part.text === output) return false;
    return trimmed === '' || part.text.trim() !== trimmed;
  });
}

function prefersContent(previous: TrackedCall | undefined, rawOutput: unknown, content: TrackedCall['content']): boolean {
  if (rawOutput === previous?.rawOutput && content === previous?.content) return previous?.contentIsNewer ?? false;
  const output = rawOutputText(rawOutput);
  const outputChanged = output !== rawOutputText(previous?.rawOutput);
  if (content && content !== previous?.content) {
    const oldBlocks = previous?.content ?? [];
    const before = withoutOutputEchoes(oldBlocks, output);
    const after = withoutOutputEchoes(content, output);
    const hasOutputText = output.trim() !== '';
    // A newly echoed output confirms it alongside the other text on the frame.
    // Once confirmed, only a change to independent text can supersede it.
    if (hasOutputText && after.length < content.length && before.length === oldBlocks.length) return false;
    if (joinBlockText(before) !== joinBlockText(after)) return !(outputChanged && hasOutputText);
  }
  const rawChanged = outputChanged || (rawOutput !== previous?.rawOutput &&
    isStructuredOutput(rawOutput) && !isDeepStrictEqual(rawOutput, previous?.rawOutput));
  return !rawChanged && !!previous?.contentIsNewer;
}

function agentWorkResult(call: TrackedCall, status: string): ToolResultMessage['content'] {
  const rawOutput = call.rawOutput;
  const output = rawOutputText(rawOutput);
  const blocks = withoutOutputEchoes(call.content ?? [], output);
  const blockText = joinBlockText(blocks);
  const trimmedOutput = output.trim();
  const trimmedBlocks = blockText.trim();
  const distinct = trimmedOutput !== '' && trimmedBlocks !== '' && trimmedOutput !== trimmedBlocks;
  const structured = isStructuredOutput(rawOutput);
  let primary: 'output' | 'metadata' | 'content';
  if (trimmedOutput && !(distinct && call.contentIsNewer)) primary = 'output';
  else if (structured && !trimmedOutput && !call.contentIsNewer) primary = 'metadata';
  else primary = 'content';

  const result: ToolResultMessage['content'] = status === 'completed' ? {} : { status };
  if (structured || (distinct && primary === 'content')) result.rawOutput = rawOutput;

  // Keeps separate progress and attachments, not a second copy of the primary text.
  const keepBlockText = primary === 'metadata' || (primary === 'output' && distinct);
  const items = keepBlockText ? blocks : blocks.filter(block => block.type !== 'content' || asObject(block.content).type !== 'text');
  if (items.length) result.items = items;
  if (primary === 'output' && !structured) result.raw = output;
  if (primary === 'content' && trimmedBlocks) result.raw = blockText;
  return result;
}

export function toolCallResult(timestamp: string, call: TrackedCall, terminal: Record<string, unknown>, status: string, previous?: TrackedCall): ToolResultMessage {
  const name = call.isMcp ? null : antigravityToolName(call);
  if (reportsPlanOrSchedule(name)) return planOrScheduleResult(timestamp, call, previous, terminal, status);
  if (isAgentWork(name)) return new ToolResultMessage(timestamp, call.toolCallId, agentWorkResult(call, status), status !== 'completed');

  // Other tools report text from the terminal frame, but a command's exit code can arrive earlier.
  const output = asString(asObject(terminal.rawOutput).output) ?? '';
  const blocks = Array.isArray(terminal.content) ? call.content ?? [] : [];
  const text = antigravityToolResultText(name ?? '', output.trim() ? output : joinBlockText(blocks));
  const exitCode = name === 'run_command' ? asObject(call.rawOutput).exit_code : undefined;
  const commandFailed = typeof exitCode === 'number' && exitCode !== 0;
  const content: ToolResultMessage['content'] = {};
  if (text.trim()) content.raw = text;
  else if (commandFailed) content.exitCode = exitCode;
  else if (status !== 'completed') content.status = status;
  return new ToolResultMessage(timestamp, call.toolCallId, content, commandFailed || status !== 'completed');
}

function acceptsPartialInput(name: string | null, input: Record<string, unknown>): boolean {
  return isAgentWork(name) || reportsPlanOrSchedule(name) || name === 'call_mcp_tool' || !!(asString(input.server) || asString(input.tool));
}

function mergeArguments(previous: TrackedCall | undefined, call: AntigravityToolCall, name: string | null) {
  if (Object.keys(call.input).length) {
    const partial = previous && (!previous.name || call.isMcp || previous.isMcp || acceptsPartialInput(name, previous.input));
    const input = partial ? { ...previous.input, ...call.input } : call.input;
    return { input, rawInput: input };
  }
  const input = previous?.input ?? call.input;
  // A native fallback retains malformed arguments; an MCP or ordinary tool uses the accumulated object instead.
  if (!name || reportsPlanOrSchedule(name)) {
    if (call.rawInput !== undefined && !isRecord(call.rawInput)) return { input, rawInput: call.rawInput };
    if (previous) return { input, rawInput: previous.rawInput };
  }
  return { input, rawInput: input };
}

export function mergeCall(previous: TrackedCall | undefined, call: AntigravityToolCall, update?: Record<string, unknown>): TrackedCall {
  const name = call.name || previous?.name || null;
  const { input, rawInput } = mergeArguments(previous, call, name);
  // ACP patches rawOutput and content independently. A repeated snapshot does not
  // make its text newer. When both change together, rawOutput takes precedence.
  const rawOutput = update?.rawOutput ?? previous?.rawOutput;
  const content = Array.isArray(update?.content)
    ? update.content.map(asObject).filter(block => block.type !== 'diff') : previous?.content;
  const isMcp = call.isMcp || !!previous?.isMcp || !!(asString(input.server) && asString(input.tool));
  return {
    ...call,
    name,
    kind: call.kind || previous?.kind || null,
    isMcp,
    planTitle: previous?.planTitle === 'excluded' ? 'excluded' : call.planTitle ?? previous?.planTitle ?? null,
    input,
    rawInput,
    rawOutput,
    content,
    contentIsNewer: prefersContent(previous, rawOutput, content),
    reportContentIsNewer: !isMcp && (!name || reportsPlanOrSchedule(name)) && prefersReportContent(previous, rawOutput, content),
  };
}

export function needsMoreEvidence(call: TrackedCall, row: ToolUseChatMessage): boolean {
  const input = call.input;
  if (!Object.keys(input).length) return true;
  if (row.type === 'mcp-tool-use') return !antigravityMcpArguments(input);
  // Plan and schedule identity remains provisional until a pending MCP address can settle.
  if (call.isMcp || !call.name || reportsPlanOrSchedule(call.name) || asString(input.server) || asString(input.tool)) return true;
  return row.type === 'external-tool-use' && acceptsPartialInput(call.name, input);
}
