import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { realpath, rm, stat } from 'node:fs/promises';
import { join } from 'node:path';
import {
  parseTerminalCreateResponse, parseTerminalListResponse, parseTerminalTerminateResponse,
  type TerminalStreamServerMessage, type TerminalCreateRequest, type TerminalTerminateRequest,
} from '../contract/terminal.js';

export const controllerStartupMs = 30_000;

export async function windowsReopenTimeoutMs(root: string) {
  const leaseRecoveryMs = 40_000;
  const ages = [];
  for (const directory of ['config', 'workspace']) {
    try {
      const lock = await stat(join(root, directory, '.garcon-workspace.lock'));
      ages.push(directory + '=' + Math.round(Date.now() - lock.mtimeMs) + 'ms');
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== 'ENOENT') throw error;
    }
  }
  console.log('Windows reopen lock ages: ' + (ages.join(', ') || 'none'));
  return controllerStartupMs + (ages.length ? leaseRecoveryMs : 0);
}

export function assertWindowsX64(bytes: Buffer) {
  assert.equal(bytes.toString('ascii', 0, 2), 'MZ');
  const pe = bytes.readUInt32LE(0x3c);
  assert.equal(bytes.readUInt32LE(pe), 0x4550);
  assert.equal(bytes.readUInt16LE(pe + 4), 0x8664);
  assert.equal(bytes.readUInt16LE(pe + 24), 0x20b);
}

export async function managedExecutor(controller: number, executable: string) {
  const query = `Get-CimInstance Win32_Process -Filter "ParentProcessId=${controller} AND Name='garcon-executor.exe'" | Select-Object ProcessId,ExecutablePath | ConvertTo-Json -Compress`;
  const result = execFileSync('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', query],
    { encoding: 'utf8', timeout: 15000 });
  const child = JSON.parse(result);
  assert.equal(await realpath(child.ExecutablePath), await realpath(executable));
  assert.ok(Number.isSafeInteger(child.ProcessId) && child.ProcessId > 0);
  return child.ProcessId as number;
}

export function powerShellStartup(send: (data: string) => void) {
  let output = '';
  let sent = false;
  return (data: string) => {
    output += data;
    const query = '\x1b[6n';
    let offset = output.indexOf(query);
    let ready = /\bPS [^\r\n]*> /.test(output);
    while (offset >= 0) {
      send('\x1b[1;1R');
      ready = true;
      output = output.slice(offset + query.length);
      offset = output.indexOf(query);
    }
    if (ready && !sent) {
      send('exit 0\r');
      sent = true;
    }
  };
}

async function exitPowerShell(origin: URL, terminalId: string, attachmentEpoch?: string) {
  const { GarconTestClient } = await import('../integration-tests/support/garcon-client.js');
  const client = await GarconTestClient.connect(origin.href, { executorId: 'local' });
  const attachmentId = crypto.randomUUID();
  try {
    const consume = powerShellStartup(data => client.sendTerminal({ type: 'terminal-input', terminalId, attachmentId, data }));
    let cursor = client.markEvents();
    client.sendTerminal({ type: 'terminal-attach', terminalId, attachmentId, attachmentEpoch,
      clientId: 'windows-dist-smoke', afterSequence: 0, intent: 'restore' });
    const deadline = performance.now() + 30000;
    for (;;) {
      const timeoutMs = Math.ceil(deadline - performance.now());
      assert.ok(timeoutMs > 0, 'Timed out waiting for PowerShell exit');
      await client.waitForEvent((event): event is TerminalStreamServerMessage =>
        'attachmentId' in event && event.attachmentId === attachmentId, 'PowerShell exit', { afterIndex: cursor, timeoutMs });
      for (const event of client.eventsSince(cursor)) {
        cursor++;
        if (!('attachmentId' in event) || event.attachmentId !== attachmentId) continue;
        if (event.type === 'terminal-error') throw new Error(event.message);
        if (event.type === 'terminal-attached') consume(event.replay.map(chunk => chunk.data).join(''));
        if (event.type === 'terminal-output') consume(event.data);
        if (event.type === 'terminal-replay-batch') {
          for (const chunk of event.chunks) consume(Buffer.from(chunk.dataBase64, 'base64').toString());
        }
        if (event.type === 'terminal-status' && event.terminal.processStatus === 'exited') {
          assert.equal(event.terminal.terminalId, terminalId);
          assert.equal(event.terminal.exitCode, 0);
          console.log('Managed Local PTY shell exited cleanly');
          return;
        }
      }
    }
  } finally {
    await client.close();
  }
}

export async function removeWindowsSmokeRoot(root: string, remove = rm) {
  for (let attempt = 0; ; attempt++) {
    try {
      await remove(root, { recursive: true, force: true });
      return;
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== 'EBUSY' || attempt >= 20) throw error;
      await Bun.sleep(250);
    }
  }
}

export async function smokeLocalPty(origin: URL, project: string) {
  const request = async (method: string, body?: TerminalCreateRequest | TerminalTerminateRequest) => {
    const url = new URL('/api/v1/terminals', origin);
    if (method === 'GET') url.searchParams.set('executorId', 'local');
    const response = await fetch(url, {
      method, signal: AbortSignal.timeout(15000),
      ...(body && { headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) }),
    });
    assert.ok(response.ok, method + ' terminals ' + response.status);
    return response.json();
  };
  const inventory = async () => {
    const listing = parseTerminalListResponse(await request('GET'));
    assert.ok(listing);
    return listing;
  };
  const { terminalRuntimeId } = await inventory();
  assert.ok(terminalRuntimeId);
  const created = parseTerminalCreateResponse(await request('POST', {
    executorId: 'local', expectedTerminalRuntimeId: terminalRuntimeId, requestId: crypto.randomUUID(),
    requestedInitialWorkingDirectory: project.replaceAll('\\', '/'),
  }));
  assert.ok(created);
  const { terminal } = created;
  const terminalId = terminal.terminalId;
  assert.ok(terminalId);
  try {
    assert.equal(terminal.processStatus, 'running');
    assert.equal(await realpath(terminal.initialWorkingDirectory), await realpath(project));
    const listing = await inventory();
    assert.ok(listing.terminals.some(item => item.terminalId === terminalId));
    await exitPowerShell(origin, terminalId, listing.attachmentEpoch);
  } finally {
    const closed = parseTerminalTerminateResponse(await request('DELETE', { terminalId, requestId: crypto.randomUUID() }));
    assert.equal(closed?.terminalId, terminalId);
  }
  assert.equal((await inventory()).terminals.length, 0);
}

function executorPresent(controller: number, pid: number, timeout: number) {
  const query = `$ErrorActionPreference = 'Stop'; @(Get-CimInstance Win32_Process -Filter "ProcessId=${pid} AND ParentProcessId=${controller} AND Name='garcon-executor.exe'").Count`;
  const result = execFileSync('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', query],
    { encoding: 'utf8', timeout, stdio: ['ignore', 'pipe', 'inherit'] }).trim();
  assert.match(result, /^[01]$/, 'Expected an explicit managed executor count');
  return result === '1';
}

export async function waitForExecutorExit(controller: number, pid: number, present = executorPresent) {
  const deadline = performance.now() + 15000;
  for (;;) {
    const remaining = Math.ceil(deadline - performance.now());
    assert.ok(remaining > 0, `Managed Local executor ${pid} still present after controller ${controller} exited`);
    if (!present(controller, pid, remaining)) return;
    await Bun.sleep(100);
  }
}
