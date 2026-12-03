import { executeShell } from '../../../../legacy/server-agents/shell/src/process.ts';

// An optional executable is a shell that cannot be started; the failure is printed instead.
const [root, source, executable] = Bun.argv.slice(2);
let stdout = '';
let stderr = '';
try {
  const result = await executeShell({
    family: 'sh',
    executable: executable ?? '/bin/sh',
    source: source!,
    cwd: root!,
    temporaryRoot: root!,
    environment: { HOME: root!, PATH: '/usr/bin:/bin', TERM: 'dumb' },
    signal: new AbortController().signal,
    output(channel, content) {
      if (channel === 'stdout') stdout += content;
      else stderr += content;
    },
  });
  process.stdout.write(JSON.stringify({ ...result, stdout, stderr }));
} catch (error) {
  const { code, message } = error as { code?: string; message: string };
  process.stdout.write(JSON.stringify({ failure: { code, message } }));
}
