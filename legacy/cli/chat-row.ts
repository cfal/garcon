import crypto from 'node:crypto';
import {
  parseChatRowContent,
  type AddChatRowRequest,
  type AddChatRowResponse,
  type ChatRowTargetResponse,
} from '@garcon/contract/chat-row-contracts';
import type { AddRowCliCommand } from './args.js';
import { CliError } from './errors.js';
import type { CliOutput } from './output.js';
import { terminalLine } from './terminal-output.js';

export interface ChatRowClient {
  getChatRowTarget(chatId: string, signal?: AbortSignal): Promise<ChatRowTargetResponse>;
  addChatRow(request: AddChatRowRequest, signal?: AbortSignal): Promise<AddChatRowResponse>;
}

export function validateAddRowContent(content: string): string {
  try {
    return parseChatRowContent(content);
  } catch (error) {
    throw new CliError(
      'arguments',
      error instanceof Error ? error.message : 'row content is invalid',
      2,
      { cause: error },
    );
  }
}

export async function runAddRow(
  command: AddRowCliCommand,
  content: string,
  client: ChatRowClient,
  output: CliOutput,
  signal?: AbortSignal,
  createId: () => string = crypto.randomUUID,
): Promise<void> {
  const response = await addRow(command, content, client, signal, createId);
  output.result([
    `chat id: ${response.chatId}`,
    `transcript view id: ${response.transcriptViewId}`,
    `ordinal: ${response.ordinal}`,
    `type: ${response.presentation.style}`,
    `format: ${response.format}`,
    `disclosure: ${response.disclosure}`,
    `status: ${response.status}`,
  ].map(terminalLine).join('\n'));
}

export async function addRow(
  command: AddRowCliCommand,
  content: string,
  client: ChatRowClient,
  signal?: AbortSignal,
  createId: () => string = crypto.randomUUID,
): Promise<AddChatRowResponse> {
  const validatedContent = validateAddRowContent(content);
  const target = await client.getChatRowTarget(command.chatId, signal);
  const clientRequestId = createId();
  const clientMessageId = createId();
  return client.addChatRow({
    clientRequestId,
    clientMessageId,
    chatId: target.chatId,
    transcriptViewId: target.transcriptViewId,
    presentation: command.presentation,
    format: command.format,
    disclosure: command.disclosure,
    ...(command.title === undefined ? {} : { title: command.title }),
    content: validatedContent,
  }, signal);
}
