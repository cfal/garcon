// Computes what the original reports for a Factory CLI it cannot start: the
// failure of a single query and of a start. Takes the binary and a directory,
// and prints the failures as JSON.
import { FactoryCliRuntime, runSingleQuery } from '../../../../legacy/server-agents/factory/src/agents/factory/factory-cli.ts';
import type { FactoryConfig } from '../../../../legacy/server-agents/factory/src/config.ts';

const config: FactoryConfig = {
  binary: () => Bun.argv[2]!,
  apiKey: () => null,
  homeOverride: () => Bun.argv[3]!,
};
const reports: Array<{ label: string; failure?: string }> = [];
async function report(label: string, run: () => Promise<unknown>) {
  try {
    await run();
    reports.push({ label });
  } catch (error) {
    reports.push({ label, failure: error instanceof Error ? error.message : String(error) });
  }
}

const options = { projectPath: Bun.argv[3]!, thinkingMode: 'none', model: 'synthetic/model' };
await report('single query', () => runSingleQuery(' fixture prompt \n', options, config));
const runtime = new FactoryCliRuntime({ config });
const events: string[] = [];
await report('start', () => runtime.startSession({
  ...options, chatId: 'synthetic-chat', model: '', permissionMode: 'default', command: 'fixture prompt',
  operation: { runId: 'run-one', publish: (event) => { events.push(event.type); } },
}));
runtime.shutdown();
process.stdout.write(JSON.stringify({ reports, events }));
