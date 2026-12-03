import { withTimeout } from './deferred.js';

const EXIT_GRACE_MS = 250;
const KILL_JOIN_MS = 2_000;

export async function superviseProbePipeline(inputCommand: string[], agentCommand: string[], outputCommand: string[]): Promise<number> {
  const stopping = Promise.withResolvers<void>();
  const stop = () => stopping.resolve();
  const children: Bun.Subprocess[] = [];
  let agent: Bun.Subprocess;
  let output: Bun.Subprocess;
  process.on('SIGTERM', stop);
  process.on('SIGINT', stop);
  try {
    const input = Bun.spawn(inputCommand, { stdin: 'inherit', stdout: 'pipe', stderr: 'inherit' });
    children.push(input);
    agent = Bun.spawn(agentCommand, { stdin: input.stdout, stdout: 'pipe', stderr: 'inherit' });
    children.push(agent);
    output = Bun.spawn(outputCommand, { stdin: agent.stdout, stdout: 'inherit', stderr: 'inherit' });
    children.push(output);
    const agentExited = agent.exited.then(() => 'agent' as const);
    const outputExited = output.exited.then(() => 'output' as const);
    const stopOrDownstreamExit = Promise.race([stopping.promise, outputExited, agentExited]);
    const first = await Promise.race([stopOrDownstreamExit, input.exited.then(() => 'input' as const)]);
    // Input EOF gives the agent a chance to finish; a dead output relay does not.
    const ended = first === 'input'
      ? await withTimeout(stopOrDownstreamExit, EXIT_GRACE_MS, () => 'Probe agent did not exit after EOF').catch(() => undefined)
      : first;
    if (ended === 'agent') {
      await withTimeout(Promise.race([outputExited, stopping.promise]), EXIT_GRACE_MS, () => 'Probe output did not drain').catch(() => undefined);
    }
  } finally {
    const signal = (name: 'SIGTERM' | 'SIGKILL') => {
      for (const child of children) {
        if (child.exitCode === null && child.signalCode === null) child.kill(name);
      }
    };
    signal('SIGTERM');
    const exited = Promise.all(children.map(child => child.exited));
    try {
      await withTimeout(exited, EXIT_GRACE_MS, () => 'Probe children did not exit after SIGTERM');
    } catch {
      signal('SIGKILL');
      await withTimeout(exited, KILL_JOIN_MS, () => 'Probe children did not exit after SIGKILL');
    } finally {
      process.off('SIGTERM', stop);
      process.off('SIGINT', stop);
    }
  }
  return agent.exitCode ?? output.exitCode ?? 0;
}
