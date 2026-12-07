import { once } from 'node:events';
import { existsSync, watch } from 'node:fs';
import { writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';
import { withTimeout } from './deferred.js';
import { superviseProbePipeline } from './supervised-probe-pipeline.js';

const probePath = fileURLToPath(import.meta.url);

function probeEnvironment(binary: string) {
  return {
    SCRIPTED_AGY: binary,
    SCRIPTED_STEER_BUN: process.execPath,
    SCRIPTED_STEER_PROBE: probePath,
  };
}

export function antigravitySteerProbeEnvironment(binary: string, steer: string) {
  return { ...probeEnvironment(binary), SCRIPTED_STEER_TEXT: steer };
}

export function antigravityPermissionRaceEnvironment(binary: string, toolCallId: string) {
  return { ...probeEnvironment(binary), SCRIPTED_STEER_PERMISSION_TOOL: toolCallId };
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

type Marker = 'steer-written' | 'agy-original-reply' | 'release-steer';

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

function isPromptEnd(line: string): boolean {
  try { return JSON.parse(line)?.result?.stopReason === 'end_turn'; }
  catch { return false; }
}

async function relay(input: boolean): Promise<void> {
  const home = process.env.HOME!;
  const steer = process.env.SCRIPTED_STEER_TEXT;
  for await (const line of createInterface({ input: process.stdin, crlfDelay: Infinity })) {
    if (input && steer && line.includes(steer)) {
      await writeFile(join(home, 'steer-written'), '');
      await waitForSteerProbeMarker(home, 'release-steer');
    }
    await forward(line);
    if (!input && isPromptEnd(line)) await writeFile(join(home, 'agy-original-reply'), '');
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
      // agy is waiting already, but the controller cannot see the gate until the steer is refused.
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
