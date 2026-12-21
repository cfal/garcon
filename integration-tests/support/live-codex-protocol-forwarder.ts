import { createHash } from 'node:crypto';
import { appendFileSync } from 'node:fs';

const realBinary = requiredEnvironment('GARCON_LIVE_CODEX_REAL_BINARY');
const approvalPath = requiredEnvironment('GARCON_LIVE_CODEX_APPROVAL_PATH');
const args = process.argv.slice(2);
const isAppServer = args.includes('app-server');
const chatIdSteerGates: string[] = isAppServer ? JSON.parse(process.env.GARCON_LIVE_CODEX_CHAT_ID_STEER_GATES ?? '[]') : [];
const child = Bun.spawn([realBinary, ...args], {
  env: process.env,
  stdin: 'inherit',
  stdout: 'pipe',
  stderr: 'inherit',
});
const decoder = new TextDecoder();
let pending = '';
const approvalIndexes = new Map<string | number, number>();
let nextApprovalIndex = 0;
let nextChatIdSteer = 0;
const startedCommands = new Set<string>();
let heldChatId: { command: string; frame: string } | undefined;

function requiredEnvironment(name: string): string {
  const value = process.env[name];
  if (!value) throw new Error(`Live Codex protocol forwarder requires ${name}.`);
  return value;
}

function isApprovalMethod(value: unknown): value is string {
  return typeof value === 'string' && [
    'item/commandExecution/requestApproval',
    'item/fileChange/requestApproval',
    'item/permissions/requestApproval',
    'item/tool/requestUserInput',
    'execCommandApproval',
    'applyPatchApproval',
  ].includes(value);
}

function forwardGated(frame: string, method?: unknown, item: Record<string, unknown> = {}): void {
  const command = chatIdSteerGates[nextChatIdSteer];
  if (command && method === 'item/completed' && item.type === 'agentMessage'
    && typeof item.text === 'string' && item.text.includes('<garcon-get-chat-id />')) {
    if (heldChatId) throw new Error('The next chat-ID request arrived before the prior command started.');
    nextChatIdSteer++;
    if (!startedCommands.has(command)) {
      heldChatId = { command, frame };
      return;
    }
  }
  if (method === 'item/started' && item.type === 'commandExecution' && typeof item.id === 'string') {
    startedCommands.add(item.id);
    if (heldChatId?.command === item.id) {
      process.stdout.write(heldChatId.frame);
      heldChatId = undefined;
    }
  }
  process.stdout.write(frame);
}

function observe(line: string, end: string): void {
  let message: Record<string, unknown>;
  try {
    const parsed = JSON.parse(line) as unknown;
    if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
      if (chatIdSteerGates.length) forwardGated(line + end);
      return;
    }
    message = parsed as Record<string, unknown>;
  } catch {
    if (chatIdSteerGates.length) forwardGated(line + end);
    return;
  }
  const params = message.params && typeof message.params === 'object' && !Array.isArray(message.params)
    ? message.params as Record<string, unknown>
    : {};
  const item = params.item && typeof params.item === 'object' && !Array.isArray(params.item)
    ? params.item as Record<string, unknown>
    : {};
  if (chatIdSteerGates.length) forwardGated(line + end, message.method, item);
  if (message.method === 'turn/started' && typeof params.threadId === 'string') {
    appendFileSync(approvalPath, `${JSON.stringify({
      type: 'turn-started', threadId: params.threadId, pid: child.pid,
    })}\n`);
  }
  if (process.env.GARCON_LIVE_CODEX_OBSERVE_TERMINAL === '1' && message.method === 'turn/completed') {
    appendFileSync(approvalPath, `${JSON.stringify({ type: 'turn-completed' })}\n`);
  }
  if (
    message.method === 'serverRequest/resolved'
    && (typeof params.requestId === 'string' || typeof params.requestId === 'number')
  ) {
    const approvalIndex = approvalIndexes.get(params.requestId);
    if (approvalIndex !== undefined) {
      approvalIndexes.delete(params.requestId);
      appendFileSync(approvalPath, `${JSON.stringify({ type: 'approval-resolved', approvalIndex })}\n`);
    }
    return;
  }
  if (
    (message.method === 'item/started' || message.method === 'item/completed')
    && item.type === 'commandExecution'
    && typeof item.id === 'string'
  ) {
    appendFileSync(
      approvalPath,
      `${JSON.stringify({
        type: message.method === 'item/started' ? 'command-item' : 'completed-command-item',
        itemId: item.id,
      })}\n`,
    );
    return;
  }
  if (!isApprovalMethod(message.method) || (typeof message.id !== 'number' && typeof message.id !== 'string')) {
    return;
  }
  approvalIndexes.set(message.id, nextApprovalIndex++);
  appendFileSync(
    approvalPath,
    `${JSON.stringify({
      type: 'approval-request',
      method: message.method,
      requestIdDigest: createHash('sha256').update(JSON.stringify(message.id)).digest('hex'),
      appServerPid: child.pid,
      approvalId: typeof params.approvalId === 'string' ? params.approvalId : null,
      itemId: typeof params.itemId === 'string' ? params.itemId : null,
      kind: typeof params.kind === 'string' ? params.kind : null,
    })}\n`,
  );
}

for await (const chunk of child.stdout) {
  if (!chatIdSteerGates.length) process.stdout.write(chunk);
  pending += decoder.decode(chunk, { stream: true });
  const lines = pending.split('\n');
  pending = lines.pop() ?? '';
  for (const line of lines) observe(line, '\n');
}
pending += decoder.decode();
if (pending) observe(pending, '');
const code = await child.exited;
if (heldChatId) throw new Error(`Codex exited before starting ${heldChatId.command}.`);
if (isAppServer) {
  appendFileSync(approvalPath, `${JSON.stringify({ type: 'client-exit', pid: child.pid, code })}\n`);
}
process.exitCode = code;
