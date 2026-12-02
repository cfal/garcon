import { withTimeout } from './deferred.js';

export async function superviseProbePipeline(inputCommand: string[], agentCommand: string[], outputCommand: string[]): Promise<number> {
  const stopping = Promise.withResolvers<number>();
  const stop = () => stopping.resolve(0);
  const children: Bun.Subprocess[] = [];
  process.on('SIGTERM', stop);
  process.on('SIGINT', stop);
  try {
    const input = Bun.spawn(inputCommand, { stdin: 'inherit', stdout: 'pipe', stderr: 'inherit' });
    children.push(input);
    const agent = Bun.spawn(agentCommand, { stdin: input.stdout, stdout: 'pipe', stderr: 'inherit' });
    children.push(agent);
    const output = Bun.spawn(outputCommand, { stdin: agent.stdout, stdout: 'inherit', stderr: 'inherit' });
    children.push(output);
    const completed = Promise.all([input.exited, agent.exited, output.exited]).then(([, , code]) => code);
    return await Promise.race([completed, stopping.promise]);
  } finally {
    const signal = (name: 'SIGTERM' | 'SIGKILL') => {
      for (const child of children) {
        if (child.exitCode === null && child.signalCode === null) child.kill(name);
      }
    };
    signal('SIGTERM');
    const exited = Promise.all(children.map(child => child.exited));
    try {
      await withTimeout(exited, 250, () => 'Probe children did not exit after SIGTERM');
    } catch {
      signal('SIGKILL');
      await exited;
    } finally {
      process.off('SIGTERM', stop);
      process.off('SIGINT', stop);
    }
  }
}
