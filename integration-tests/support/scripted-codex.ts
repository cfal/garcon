// Runs the real pinned Codex binary with its model swapped for a script. The topology is the
// live one -- Codex talks to the credential proxy, the proxy forwards upstream -- with the
// upstream pointed at FakeCodexModel, so provider behavior stays real while
// every model choice is deterministic and no credential is required.

import { writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { shellQuote } from '../../server/legacy/cli/shell-quote.js';
import { codexAssistantMessage, codexExecCommandCall, FakeCodexModel } from './fake-codex-model.js';
import { LIVE_TURN_TIMEOUT_MS } from './live-agent.js';
import {
  codexRequestModel,
  startLiveCodexTestEnvironment,
  type CodexTestToolMode,
  type LiveCodexTestEnvironment,
} from './live-codex.js';

export interface ScriptedCodexTestEnvironment extends LiveCodexTestEnvironment {
  readonly model: FakeCodexModel;
}

export function scriptGatedCodexToolTurn(model: FakeCodexModel, callId: string, reply: string) {
  const entered = `.codex-${callId}-entered`;
  const released = `.codex-${callId}-released`;
  model.scriptTurn([codexExecCommandCall(callId,
    `touch ${shellQuote(entered)} && while [ ! -f ${shellQuote(released)} ]; do sleep 0.05; done`)]);
  // Codex can yield a running command back to the model before it exits.
  const continuation = model.scriptHeldTurn([codexAssistantMessage(reply)]);
  return {
    async waitForEntry(projectPath: string) {
      const path = join(projectPath, entered);
      const deadline = Date.now() + LIVE_TURN_TIMEOUT_MS;
      while (Date.now() < deadline) {
        if (await Bun.file(path).exists()) return;
        await Bun.sleep(20);
      }
      throw new Error(`Codex tool did not enter ${path}`);
    },
    async release(projectPath: string) {
      try {
        await writeFile(join(projectPath, released), 'release');
      } finally {
        continuation.release();
      }
    },
  };
}

export async function startScriptedCodexTestEnvironment(options: {
  readonly supportedTools?: readonly string[];
  readonly toolMode?: CodexTestToolMode;
  readonly model?: string;
} = {}): Promise<ScriptedCodexTestEnvironment> {
  const model = FakeCodexModel.start();
  let environment: LiveCodexTestEnvironment;
  try {
    environment = await startLiveCodexTestEnvironment({
      upstreamUrl: model.responsesUrl,
      testingKey: `garcon-scripted-codex-${crypto.randomUUID()}`,
      gitTransport: 'file-only',
      toolMode: options.toolMode,
      supportedTools: options.supportedTools,
      model: options.model ?? codexRequestModel(),
    });
  } catch (error) {
    model.stop();
    throw error;
  }
  return {
    ...environment,
    model,
    async dispose() {
      try {
        await environment.dispose();
      } finally {
        model.stop();
      }
    },
  };
}
