import { executeShell } from '../../../../server-agents/shell/src/process.ts';

const [root, source] = Bun.argv.slice(2);
let stdout = '';
let stderr = '';
const result = await executeShell({
  family: 'sh',
  executable: '/bin/sh',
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
