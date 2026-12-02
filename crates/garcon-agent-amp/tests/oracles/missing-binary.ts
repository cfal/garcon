// Computes what the original reports for an Amp CLI it cannot start: the
// failures of a single query, a thread export, a thread creation, a start,
// and a turn launch, for the `spawn_failure` reporting of the port. Takes the
// missing binary, a directory, and a thread-creating CLI, and prints the
// failures as JSON.
import type { AgentLogger } from '../../../../legacy/server-agents/interface/src/contracts/host.ts';
import { getAmpAuthStatus } from '../../../../legacy/server-agents/amp/src/agents/amp/amp-auth.ts';
import { AmpCliRuntime, createThread, exportThread, runSingleQuery } from '../../../../legacy/server-agents/amp/src/agents/amp/amp-cli.ts';
import type { AmpConfig } from '../../../../legacy/server-agents/amp/src/config.ts';

const [missing, root, threadCli] = Bun.argv.slice(2) as [string, string, string];
const logger: AgentLogger = { debug() {}, info() {}, warn() {}, error() {} };
const reports: Array<{ label: string; failure?: string }> = [];
async function report(label: string, run: () => Promise<unknown>) {
  try {
    await run();
    reports.push({ label });
  } catch (error) {
    reports.push({ label, failure: error instanceof Error ? error.message : String(error) });
  }
}

const missingConfig: AmpConfig = { binary: () => missing };
const id = 'T-00000000-0000-4000-8000-000000000001';
await report('single query', () => runSingleQuery(' fixture prompt \n', { projectPath: root }, missingConfig, logger));
await report('export', () => exportThread(id, { cwd: root }, missingConfig));
await report('create thread', () => createThread({ cwd: root }, missingConfig));

const start = (runId: string, events: Array<Record<string, unknown>>) => ({
  chatId: 'synthetic-chat', projectPath: root, model: 'low', permissionMode: 'bypassPermissions',
  command: 'fixture prompt',
  operation: {
    runId,
    publish(event: { type: string; error?: { message?: string } | null }) {
      events.push({ type: event.type, message: event.error?.message });
    },
  },
});

const startEvents: Array<Record<string, unknown>> = [];
const runtime = new AmpCliRuntime({ config: missingConfig, logger });
await report('start', () => runtime.startSession(start('run-one', startEvents)));
runtime.shutdown();

// The thread is created by a CLI that exists; the turn is launched by the missing one.
let launched = 0;
const vanishing: AmpConfig = { binary: () => launched++ === 0 ? threadCli : missing };
const launchEvents: Array<Record<string, unknown>> = [];
const vanishingRuntime = new AmpCliRuntime({ config: vanishing, logger });
await report('turn launch', () => vanishingRuntime.startSession(start('run-two', launchEvents)));
vanishingRuntime.shutdown();

const { authenticated, canReauth, label } = await getAmpAuthStatus(missingConfig);
const auth = { authenticated, canReauth, label: label || 'Amp', source: authenticated ? 'cli' : 'none' };
process.stdout.write(JSON.stringify({ reports, startEvents, launchEvents, auth }));
