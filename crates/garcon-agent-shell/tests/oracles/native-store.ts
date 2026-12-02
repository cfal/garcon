import { Database } from 'bun:sqlite';
import { NativeLog } from '../../../../legacy/server-agents/shell/src/native-store.ts';

const log = new NativeLog(new Database(Bun.argv[2]!, { strict: true, readwrite: true }));
try {
  const rows = [];
  for await (const batch of log.messages(new AbortController().signal)) rows.push(...batch);
  process.stdout.write(JSON.stringify(rows));
} finally {
  log.close();
}
