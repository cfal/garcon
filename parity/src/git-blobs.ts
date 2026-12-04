import { execFileSync, spawn } from 'node:child_process';

export interface GitBlob {
  mode: string;
  oid: string;
}

export const recordingRoots = {
  suites: 'parity/suite-traces/',
  goldens: 'parity/golden/',
  scenarios: 'parity/scenarios/',
  policies: [
    'known-differences.json', 'known-differences.md', 'trace-unstable.json', 'search-rebuild-progress.json',
    'suite-original-only.json', 'suite-fixture-only.json', 'suite-native-counterparts.json',
    'suite-trace-regressions.json', 'legacy-launch-cohorts.json',
  ].map(file => `parity/${file}`),
};

export function committedBlobs(cwd: string, revision: string, paths: readonly string[]): Map<string, GitBlob> {
  const git = (args: string[]) => execFileSync('git', args, { cwd, encoding: 'utf8' });
  const commit = git(['rev-parse', '--verify', '--end-of-options', `${revision}^{commit}`]).trim();
  const tree = git(['ls-tree', '-r', '-z', commit, '--', ...paths]);
  return new Map(tree.split('\0').filter(Boolean).map(line => {
    const tab = line.indexOf('\t');
    const [mode, type, oid] = line.slice(0, tab).split(' ');
    const path = line.slice(tab + 1);
    if (tab < 0 || type !== 'blob' || !mode || !oid) throw new Error(`${revision}: expected a blob at ${path}`);
    return [path, { mode, oid }];
  }));
}

// Request one blob at a time and consume exactly the byte length Git announces.
export async function withGitBlobs<T>(cwd: string, run: (read: (oid: string) => Promise<string>) => Promise<T>): Promise<T> {
  const git = spawn('git', ['cat-file', '--batch'], { cwd, stdio: ['pipe', 'pipe', 'inherit'] });
  const closed = new Promise<number | null>((resolve, reject) => {
    git.once('error', reject);
    git.once('close', resolve);
  });
  const chunks = git.stdout[Symbol.asyncIterator]();
  let buffered = Buffer.alloc(0);
  async function fill() {
    const next = await chunks.next();
    if (next.done) throw new Error('Truncated git cat-file output');
    buffered = Buffer.from(next.value);
  }
  async function read(oid: string): Promise<string> {
    await new Promise<void>((resolve, reject) => git.stdin.write(`${oid}\n`, error => error ? reject(error) : resolve()));
    let header = '';
    for (;;) {
      const newline = buffered.indexOf(10);
      if (newline !== -1) {
        header += buffered.subarray(0, newline).toString('ascii');
        buffered = buffered.subarray(newline + 1);
        break;
      }
      header += buffered.toString('ascii');
      await fill();
    }
    const [id, type, length] = header.split(' ');
    const size = Number(length);
    if (id !== oid || type !== 'blob' || !Number.isSafeInteger(size) || size < 0) {
      throw new Error(`Cannot read committed blob ${oid}: ${header}`);
    }
    const bytes = Buffer.allocUnsafe(size);
    for (let offset = 0; offset < size;) {
      if (!buffered.length) await fill();
      const count = Math.min(size - offset, buffered.length);
      buffered.copy(bytes, offset, 0, count);
      buffered = buffered.subarray(count);
      offset += count;
    }
    if (!buffered.length) await fill();
    if (buffered[0] !== 10) throw new Error(`Missing terminator for git blob ${oid}`);
    buffered = buffered.subarray(1);
    return new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(bytes);
  }
  // stdin can raise EPIPE when Git cannot supply an object. The write callback or close reports it.
  git.stdin.on('error', () => {});
  try {
    return await run(read);
  } finally {
    git.stdin.end();
    // Drain stdout even if an invalid blob or a caller error stopped consumption early.
    for await (const _ of { [Symbol.asyncIterator]: () => chunks }) { /* drain */ }
    if (await closed !== 0) throw new Error('git cat-file failed');
  }
}
