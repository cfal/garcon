import { readdirSync, readFileSync } from 'node:fs';

export function isLeftoverProcessArgs(argv: readonly string[], workspaceRoot?: string): boolean {
  const executable = argv[0] ?? '';
  const program = executable.split('/').at(-1) ?? '';
  const inWorkspace = !workspaceRoot || executable.startsWith(`${workspaceRoot.replace(/\/+$/, '')}/`);
  if (inWorkspace && (program === 'garcon-controller' || program === 'garcon-executor' || program.startsWith('bombadil-linux-'))) return true;
  return argv.some(arg => arg.startsWith('--user-data-dir=') && arg.includes('chrome_user_data_'));
}

export function findLeftoverProcesses(workspaceRoot?: string): Array<{ pid: number; program: string }> {
  const found: Array<{ pid: number; program: string }> = [];
  for (const entry of readdirSync('/proc')) {
    if (!/^\d+$/.test(entry)) continue;
    const pid = Number(entry);
    if (pid === process.pid) continue;
    try {
      const raw = readFileSync(`/proc/${pid}/cmdline`, 'utf8');
      if (!raw) continue;
      const argv = raw.split('\0').filter(Boolean);
      if (isLeftoverProcessArgs(argv, workspaceRoot)) {
        found.push({ pid, program: `${argv[0]} ${argv[1] ?? ''}`.slice(0, 120) });
      }
    } catch {
    }
  }
  return found.sort((a, b) => a.pid - b.pid).slice(0, 50);
}

if (import.meta.main) {
  const workspaceRoot = process.env.GITHUB_WORKSPACE || undefined;
  const leftover = findLeftoverProcesses(workspaceRoot);
  if (leftover.length > 0) {
    console.error(`::error::Found ${leftover.length} leftover Bombadil or Garcon processes from earlier steps (refusing to start next backend):`);
    for (const item of leftover.slice(0, 20)) console.error(`${item.pid} ${item.program}`);
    process.exit(1);
  }
  console.log('No leftover Bombadil or Garcon processes from earlier steps');
}
