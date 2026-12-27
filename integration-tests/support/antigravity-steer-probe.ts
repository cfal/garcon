import { once } from 'node:events';
import { appendFileSync, existsSync, watch } from 'node:fs';
import { readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';
import { withTimeout } from './deferred.js';
import type { IntegrationFixtureOptions } from './integration-fixture.js';
import { completeJsonLines } from './json-lines.js';
import type { ScriptedAntigravityTestEnvironment } from './scripted-antigravity.js';
import { superviseProbePipeline } from './supervised-probe-pipeline.js';

const probePath = fileURLToPath(import.meta.url);

export function antigravitySteerProbeEnvironment(binary: string, steer?: string) {
  return {
    SCRIPTED_AGY: binary,
    SCRIPTED_STEER_BUN: process.execPath,
    SCRIPTED_STEER_PROBE: probePath,
    ...(steer === undefined ? {} : { SCRIPTED_STEER_TEXT: steer }),
  };
}

export function antigravitySteerProbeOptions(
  environment: ScriptedAntigravityTestEnvironment,
  probe: { readonly steer?: string; readonly opening?: string; readonly permissionTool?: string },
): Pick<IntegrationFixtureOptions, 'serverEnvironment' | 'resolveServerEnvironment' | 'prepareWorkspace'> {
  return {
    serverEnvironment: {
      ...environment.serverEnvironment,
      ...antigravitySteerProbeEnvironment(environment.serverEnvironment.GARCON_ANTIGRAVITY_BINARY, probe.steer),
      ...(probe.opening === undefined ? {} : { SCRIPTED_STEER_OPENING: probe.opening }),
      ...(probe.permissionTool === undefined ? {} : { SCRIPTED_STEER_PERMISSION_TOOL: probe.permissionTool }),
    },
    resolveServerEnvironment: (dirs) => ({ GARCON_ANTIGRAVITY_BINARY: join(dirs.home, 'hold-steer') }),
    async prepareWorkspace(dirs) {
      await environment.prepareWorkspace(dirs);
      await writeAntigravitySteerProbe(dirs.home);
    },
  };
}

export async function writeAntigravitySteerProbe(home: string): Promise<string> {
  const path = join(home, 'hold-steer');
  await writeFile(path, [
    '#!/bin/sh',
    'if [ "$1" != acp ]; then exec "$SCRIPTED_AGY" "$@"; fi',
    'exec "$SCRIPTED_STEER_BUN" "$SCRIPTED_STEER_PROBE" supervise "$@"',
    '',
  ].join('\n'), { mode: 0o700 });
  return path;
}

type Marker = 'steer-written' | 'agy-original-reply' | 'release-steer' | 'steer-opening-chunk';

export type SteerProbeEvidence =
  | { readonly kind: 'chunk'; readonly messageId: string | null; readonly text: string }
  | {
      readonly kind: 'prompt-end';
      readonly stopReason: string | null;
      readonly usage: { readonly totalTokens?: number } | null;
    };

export async function readSteerProbeEvidence(home: string): Promise<SteerProbeEvidence[]> {
  return completeJsonLines<SteerProbeEvidence>(await readFile(join(home, 'steer-evidence.jsonl'), 'utf8'));
}

export async function waitForSteerProbeMarker(home: string, marker: Marker, timeoutMs?: number): Promise<void> {
  const path = join(home, marker);
  const ready = Promise.withResolvers<void>();
  const watcher = watch(home, () => {
    if (existsSync(path)) ready.resolve();
  });
  watcher.on('error', ready.reject);
  try {
    if (existsSync(path)) return;
    if (timeoutMs === undefined) await ready.promise;
    else await withTimeout(ready.promise, timeoutMs, () => `Steering probe did not observe ${marker}`);
  } finally {
    watcher.close();
  }
}

async function forward(line: string): Promise<void> {
  if (!process.stdout.write(`${line}\n`)) await once(process.stdout, 'drain');
}

interface ProbeFrame {
  readonly method?: unknown;
  readonly result?: {
    readonly stopReason?: unknown;
    readonly usage?: { readonly totalTokens?: number } | null;
  } | null;
  readonly params?: {
    readonly update?: {
      readonly sessionUpdate?: unknown;
      readonly messageId?: unknown;
      readonly content?: { readonly text?: unknown } | null;
    } | null;
  } | null;
}

function parseFrame(line: string): ProbeFrame | undefined {
  try {
    const value: unknown = JSON.parse(line);
    return value !== null && typeof value === 'object' ? value as ProbeFrame : undefined;
  } catch { return undefined; }
}

function evidenceRecord(frame: ProbeFrame): SteerProbeEvidence | undefined {
  const result = frame.result;
  if (result && result.stopReason !== undefined) {
    return {
      kind: 'prompt-end',
      stopReason: typeof result.stopReason === 'string' ? result.stopReason : null,
      usage: result.usage ?? null,
    };
  }
  const update = frame.params?.update;
  if (frame.method !== 'session/update' || update?.sessionUpdate !== 'agent_message_chunk') return;
  const text = update.content?.text;
  if (typeof text !== 'string' || text.length === 0) return;
  return {
    kind: 'chunk',
    messageId: typeof update.messageId === 'string' && update.messageId.length > 0 ? update.messageId : null,
    text,
  };
}

async function relay(input: boolean): Promise<void> {
  const home = process.env.HOME!;
  const steer = process.env.SCRIPTED_STEER_TEXT;
  const opening = process.env.SCRIPTED_STEER_OPENING;
  for await (const line of createInterface({ input: process.stdin, crlfDelay: Infinity })) {
    if (input && steer && line.includes(steer)) {
      await writeFile(join(home, 'steer-written'), '');
      await waitForSteerProbeMarker(home, 'release-steer');
    }
    await forward(line);
    if (input) continue;
    const frame = parseFrame(line);
    const record = frame ? evidenceRecord(frame) : undefined;
    if (record?.kind === 'prompt-end' && record.stopReason === 'end_turn') {
      await writeFile(join(home, 'agy-original-reply'), '');
    }
    if (!opening || !record) continue;
    appendFileSync(join(home, 'steer-evidence.jsonl'), `${JSON.stringify(record)}\n`);
    if (record.kind === 'chunk' && record.messageId !== null && record.text.includes(opening)
      && !existsSync(join(home, 'steer-opening-chunk'))) {
      appendFileSync(join(home, 'steer-opening-chunk'), '');
    }
  }
}

async function relayPermissionRace(toolCallId: string): Promise<void> {
  let waitingForPermission = true;
  let toolUpdates: string[] | undefined;
  let permission: string | undefined;
  for await (const line of createInterface({ input: process.stdin, crlfDelay: Infinity })) {
    const frame = JSON.parse(line);
    if (waitingForPermission && frame.method === 'session/request_permission'
      && frame.params?.toolCall?.toolCallId === toolCallId) {
      permission = line;
      waitingForPermission = false;
      for (const update of toolUpdates ?? []) await forward(update);
      toolUpdates = undefined;
    } else if (waitingForPermission && (toolUpdates || frame.params?.update?.toolCallId === toolCallId)) {
      (toolUpdates ??= []).push(line);
    } else {
      await forward(line);
      if (permission && frame.error?.code === -32603
        && frame.error.message?.includes('answer it or send session/cancel, then send this prompt again')) {
        await forward(permission);
        permission = undefined;
      }
    }
  }
}

if (import.meta.main) {
  const [, , mode, ...args] = process.argv;
  if (mode === 'supervise') {
    const command = [process.execPath, probePath];
    process.exitCode = await superviseProbePipeline(
      [...command, 'input'], [process.env.SCRIPTED_AGY!, ...args], [...command, 'output'],
    );
  } else if (mode === 'output' && process.env.SCRIPTED_STEER_PERMISSION_TOOL) {
    await relayPermissionRace(process.env.SCRIPTED_STEER_PERMISSION_TOOL);
  } else await relay(mode === 'input');
}
