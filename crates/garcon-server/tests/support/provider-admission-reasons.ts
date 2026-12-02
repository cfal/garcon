import { mkdir, mkdtemp } from 'node:fs/promises';
import { join } from 'node:path';
import { AmpCliRuntime } from '../../../../legacy/server-agents/amp/src/agents/amp/amp-cli.ts';
import { FactoryCliRuntime } from '../../../../legacy/server-agents/factory/src/agents/factory/factory-cli.ts';
import { createAgentResourceRef, type AgentHost, type AgentStartRequestV5 } from '../../../../legacy/server-agents/interface/src/index.ts';
import ShellIntegration from '../../../../legacy/server-agents/shell/src/index.ts';
import { ChatCommandSettlement } from '../../../../legacy/server/controller/commands/chat-command-settlement.ts';
import { CommandLedger } from '../../../../legacy/server/controller/commands/command-ledger.ts';
import { coordinatorTrace } from '../../../garcon-execution/tests/support/coordinator-oracle.ts';

const [binary, directory] = Bun.argv.slice(2) as [string, string];
const chatId = '1783725900000000';
const runId = 'synthetic-run';
const operation = { runId, publish() {} };
const logger = { debug() {}, info() {}, warn() {}, error() {} };
const scenarios = ['admission-stop', 'admission-shutdown', 'admission-deletion'] as const;
const providers = ['shell', 'amp', 'factory'] as const;

async function waitFor(root: string, name: string) {
  const deadline = performance.now() + 8_000;
  while (!(await Bun.file(join(root, name)).exists())) {
    if (performance.now() > deadline) throw new Error('Missing fixture marker: ' + name);
    await Bun.sleep(5);
  }
}

async function cancelWrite(provider: 'amp' | 'factory', root: string, reason: string) {
  const config = { binary: () => binary, apiKey: () => null, homeOverride: () => root };
  const terminationTimings = { termMs: 5_000, killMs: 1_000 };
  const runtime = provider === 'amp'
    ? new AmpCliRuntime({ config, logger, terminationTimings })
    : new FactoryCliRuntime({ config, logger, terminationTimings });
  const controller = new AbortController();
  const launch = runtime.startSession({
    chatId, projectPath: root, model: '', permissionMode: 'default', thinkingMode: 'none',
    command: 'x'.repeat(4 * 1024 * 1024), operation,
    executionAdmission: { signal: controller.signal, async markStarted() {} },
  }).then(() => null, (error: unknown) => error);
  try {
    await Promise.race([
      waitFor(root, 'input-blocked'),
      launch.then((error) => { throw new Error('Launch did not block', { cause: error }); }),
    ]);
    controller.abort(new Error(reason));
    await waitFor(root, 'input-terminated');
    await Bun.write(join(root, 'read-input'), '');
    return await launch;
  } finally {
    runtime.shutdown();
  }
}

async function cancelShellLaunch(root: string, reason: string) {
  const host: AgentHost = {
    agentId: 'shell', scope: { executorId: 'local', instanceId: 'fixture', integrationId: 'shell' },
    logger, environment: { get: () => undefined },
    apiProviders: { async resolveCredential() { throw new Error('No credentials expected'); } },
    migrations: { async getVersion() { return 1; }, async read() { return undefined; }, async commit() {} },
    storage: {
      rootDirectory: root,
      async directory(namespace) {
        const path = join(root, namespace);
        await mkdir(path, { recursive: true, mode: 0o700 });
        return path;
      },
      async claimLegacyWorkspaceDirectory() { return { moved: 0, skipped: 0 }; },
    },
  };
  const shell = new ShellIntegration(host);
  const producerBinding = createAgentResourceRef(host.scope, 'producer');
  await shell.producers.bind({ binding: producerBinding, chatId });
  const request: AgentStartRequestV5 = {
    chatId, projectPath: root, model: 'notes', permissionMode: 'default', thinkingMode: 'none',
    settings: shell.settings.defaults(), endpoint: null, runId, producerBinding,
    prompt: 'synthetic', attachments: [], carriedContext: null,
  };
  const previous = new AbortController();
  await shell.execution.start({ ...request, runId: 'previous' }, { signal: previous.signal });
  previous.abort();
  const controller = new AbortController();
  const launch = shell.execution.start(request, { signal: controller.signal });
  controller.abort(new Error(reason));
  try {
    return await launch.then(() => null, (error: unknown) => error);
  } finally {
    await shell.lifecycle.stop();
  }
}

const receipts = [];
for (const scenario of scenarios) {
  const cause = scenario.slice('admission-'.length);
  const expected = (await coordinatorTrace(scenario)).values[0] as { error: string };
  for (const provider of providers) {
    const root = await mkdtemp(join(directory, 'original-'));
    const failure = provider === 'shell'
      ? await cancelShellLaunch(root, expected.error)
      : await cancelWrite(provider, root, expected.error);
    if (!(failure instanceof Error) || failure.message !== expected.error) {
      throw new Error(provider + ' ' + cause + ': original lost the reason', { cause: failure });
    }
    const ledger = new CommandLedger();
    const accepted = await ledger.accept({
      chatId, commandType: 'chat-start', clientRequestId: cause, turnId: runId, payload: {},
    });
    await new ChatCommandSettlement(ledger).settleOperationFailure(accepted.record, failure);
    const receipt = await ledger.getTurnRecord(chatId, runId);
    receipts.push({ provider, cause, error: receipt?.error, errorCode: receipt?.errorCode });
  }
}
process.stdout.write(JSON.stringify(receipts));
