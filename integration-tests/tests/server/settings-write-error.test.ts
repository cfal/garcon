import { describe, expect, test } from 'bun:test';
import { dlopen, FFIType, ptr } from 'bun:ffi';
import { closeSync, readSync } from 'node:fs';
import { mkdir, mkdtemp, readFile, readdir, readlink, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import type { RemoteSettingsSnapshot } from '../../../contract/settings.js';
import { Deferred, withTimeout } from '../../support/deferred.js';
import { GarconProcess } from '../../support/garcon-process.js';

const repoRoot = fileURLToPath(new URL('../../..', import.meta.url));
const settingsFileName = 'project-settings.json';
const initial = 'Fixture before the failed write';
const changed = 'Fixture after the failed write';
const ignoreFileSizeSignal = fileURLToPath(new URL('../../support/ignore-file-size-signal.ts', import.meta.url));
const events = {
  closeWrite: 0x0008,
  open: 0x0020,
  movedFrom: 0x0040,
  movedTo: 0x0080,
  create: 0x0100,
  delete: 0x0200,
  overflow: 0x4000,
  ignored: 0x8000,
};

// Unlike fs.watch, inotify distinguishes unlink from replacement and reports queue overflow.
function watchCandidates(directory: string) {
  const libc = dlopen('libc.so.6', {
    inotify_init1: { args: [FFIType.i32], returns: FFIType.i32 },
    inotify_add_watch: { args: [FFIType.i32, FFIType.ptr, FFIType.u32], returns: FFIType.i32 },
  });
  const fd = libc.symbols.inotify_init1(0x80800); // O_CLOEXEC | O_NONBLOCK
  try {
    if (fd < 0) throw new Error('Could not open inotify for settings write');
    const mask = events.open | events.closeWrite | events.create | events.delete | events.movedFrom | events.movedTo;
    const path = Buffer.from(`${directory}\0`);
    if (libc.symbols.inotify_add_watch(fd, ptr(path), mask) < 0) {
      throw new Error('Could not watch the settings workspace');
    }
  } catch (error) {
    if (fd >= 0) closeSync(fd);
    throw error;
  } finally {
    libc.close();
  }
  return {
    read() {
      const buffer = Buffer.alloc(64 * 1024);
      const records: Array<{ mask: number; name: string }> = [];
      for (;;) {
        let size: number;
        try {
          size = readSync(fd, buffer, 0, buffer.length, null);
        } catch (error) {
          if ((error as NodeJS.ErrnoException).code === 'EAGAIN') return records;
          throw error;
        }
        if (size === 0) throw new Error('Settings candidate watch ended unexpectedly');
        for (let offset = 0; offset < size;) {
          const mask = buffer.readUInt32LE(offset + 4);
          const length = buffer.readUInt32LE(offset + 12);
          const end = offset + 16 + length;
          if (end > size || mask & (events.overflow | events.ignored)) {
            throw new Error('Settings candidate watch lost events');
          }
          records.push({ mask, name: buffer.toString('utf8', offset + 16, end).split('\0', 1)[0]! });
          offset = end;
        }
      }
    },
    close: () => closeSync(fd),
  };
}

async function processLimit(pid: number) {
  const line = /^Max file size\s+(\S+)\s+(\S+)\s+bytes[ \t]*$/m.exec(await readFile(`/proc/${pid}/limits`, 'utf8'));
  if (!line) throw new Error('Controller file-size limit is missing');
  return { soft: line[1]!, hard: line[2]! };
}

async function startTicks(pid: number) {
  const stat = await readFile(`/proc/${pid}/stat`, 'utf8');
  const start = Number(stat.slice(stat.lastIndexOf(') ') + 2).trim().split(/\s+/)[19]);
  if (!Number.isSafeInteger(start)) throw new Error('Controller start time is missing');
  return start;
}

function setSoftLimit(prlimit: string, pid: number, soft: string) {
  const result = Bun.spawnSync([prlimit, '--pid', String(pid), `--fsize=${soft}:`]);
  if (result.exitCode !== 0) throw new Error(result.stderr.toString());
}

async function settingsRequest(garcon: GarconProcess, token: string, title?: string) {
  const reply = await fetch(`${garcon.baseUrl}/api/v1/app/settings`, {
    method: title === undefined ? 'GET' : 'PUT',
    headers: { authorization: `Bearer ${token}`, 'content-type': 'application/json' },
    ...(title === undefined ? {} : { body: JSON.stringify({ ui: { appIdentity: { title } } }) }),
    signal: AbortSignal.timeout(10_000),
  });
  return { status: reply.status, body: await reply.json() };
}

async function savedIdentity(garcon: GarconProcess, token: string) {
  const reply = await settingsRequest(garcon, token);
  expect(reply.status).toBe(200);
  const snapshot = reply.body as RemoteSettingsSnapshot;
  return { version: snapshot.version, title: snapshot.ui.appIdentity?.title };
}

describe.skipIf(process.platform !== 'linux')('settings filesystem errors (Linux)', () => {
  test('a failed candidate write preserves the committed settings across restart', async () => {
    const prlimit = Bun.which('prlimit');
    if (!prlimit) throw new Error('The Linux settings write-error test needs prlimit');
    const root = await mkdtemp(join(tmpdir(), 'garcon-settings-write-error-'));
    const native = (process.env.GARCON_TEST_CONTROLLER ?? 'rust') === 'rust';
    const launchPrefix = native
      ? ['/bin/sh', '-ec', 'trap "" XFSZ; exec "$@"', 'garcon-fsize']
      : ['/bin/sh', '-ec', 'trap "" XFSZ; preload=$1; bun=$2; shift 2; exec "$bun" --preload "$preload" "$@"',
        'garcon-fsize', ignoreFileSizeSignal];
    const signalArmed = new Deferred<void>();
    const dirs = {
      repoRoot,
      configDir: join(root, 'config'),
      workspaceDir: join(root, 'workspace'),
      projectDir: join(root, 'project'),
      homeDir: join(root, 'home'),
      launchPrefix,
      onLogLine: (line: string) => {
        if (line.includes('Fixture armed SIGXFSZ ignore')) signalArmed.resolve();
      },
    };
    const settingsFile = join(dirs.workspaceDir, settingsFileName);
    const leftovers = async () => (await readdir(dirs.workspaceDir)).filter(name =>
      name.startsWith(`.${settingsFileName}.`) || name.startsWith(`${settingsFileName}.corrupt-`));
    let garcon: GarconProcess | undefined;
    try {
      await Promise.all([dirs.configDir, dirs.workspaceDir, dirs.projectDir, dirs.homeDir].map(dir => mkdir(dir)));
      garcon = await GarconProcess.start(dirs);
      const token = garcon.authToken;
      if (!token) throw new Error('Controller did not authenticate the fixture account');
      expect((await settingsRequest(garcon, token, initial)).status).toBe(200);
      const before = await savedIdentity(garcon, token);
      expect(before.title).toBe(initial);
      expect(before.version).toBeGreaterThan(0);
      const previous = await readFile(settingsFile);
      expect(await leftovers()).toEqual([]);
      const pid = garcon.pid;
      if (!pid) throw new Error('Settings controller exited before write');
      const identity = await startTicks(pid);
      const executable = await readlink(`/proc/${pid}/exe`);
      const argv = (await readFile(`/proc/${pid}/cmdline`, 'utf8')).split('\0');
      expect(argv).toContain(dirs.workspaceDir);
      if (!native) {
        process.kill(pid, 'SIGUSR2');
        await withTimeout(signalArmed.promise, 5_000, () => 'Bun did not arm the fixture signal disposition');
      }
      const status = await readFile(`/proc/${pid}/status`, 'utf8');
      const ignored = /^SigIgn:\s+([0-9a-f]+)$/m.exec(status);
      if (!ignored) throw new Error('Controller ignored-signal mask is missing');
      expect(BigInt(`0x${ignored[1]}`) & (1n << 24n)).not.toBe(0n); // Linux SIGXFSZ is 25.
      const saved = await processLimit(pid);
      expect(saved.soft).not.toBe('0');
      const watch = watchCandidates(dirs.workspaceDir);
      let faultReply: Awaited<ReturnType<typeof settingsRequest>>;
      let candidateEvents: ReturnType<typeof watch.read>;
      try {
        try {
          setSoftLimit(prlimit, pid, '0');
          const installed = await processLimit(pid);
          expect(installed).toEqual({ soft: '0', hard: saved.hard });
          console.log('settings fault armed', { executable, argv, pid, identity, ignored: ignored[1], saved, installed });
          faultReply = await settingsRequest(garcon, token, changed);
          expect(await processLimit(pid)).toEqual(installed);
        } finally {
          garcon.assertNoUnexpectedExit();
          expect(await startTicks(pid)).toBe(identity);
          setSoftLimit(prlimit, pid, saved.soft);
          expect(await processLimit(pid)).toEqual(saved);
        }
        candidateEvents = watch.read().filter(({ name }) =>
          name === settingsFileName || (name.startsWith(`.${settingsFileName}.${pid}.`) && name.endsWith('.tmp')));
      } finally {
        watch.close();
      }
      garcon.assertNoUnexpectedExit();
      const after = await readFile(settingsFile);
      const inventory = await leftovers();
      console.log('settings fault result', {
        reply: faultReply,
        beforeBytes: previous.length,
        afterBytes: after.length,
        candidateEvents,
        inventory,
        diagnostics: garcon.logs.filter(line => /EFBIG|[Ff]ile too large/.test(line)),
      });
      expect(faultReply).toEqual({
        status: 500,
        body: { success: false, error: 'Internal server error', errorCode: 'INTERNAL_ERROR', retryable: true },
      });
      const candidate = candidateEvents.find(({ mask }) => mask === events.create);
      if (!candidate) throw new Error('No request-scoped settings candidate was created');
      expect(candidate.name.startsWith(`.${settingsFileName}.${pid}.`)).toBe(true);
      expect(candidateEvents.filter(({ name }) => name === candidate.name).map(({ mask }) => mask))
        .toEqual([events.create, events.open, events.closeWrite, events.delete]);
      expect(candidateEvents.filter(({ mask }) => mask === events.create)).toHaveLength(1);
      expect(candidateEvents.some(({ mask }) => (mask & (events.movedFrom | events.movedTo)) !== 0)).toBe(false);
      expect(after).toEqual(previous);
      expect(inventory).toEqual([]);
      expect(await savedIdentity(garcon, token)).toEqual(before);
      await garcon.stop();
      garcon = undefined;
      garcon = await GarconProcess.start({ ...dirs, authentication: 'existing' });
      expect(await savedIdentity(garcon, token)).toEqual(before);
      expect(await readFile(settingsFile)).toEqual(previous);
      expect(await leftovers()).toEqual([]);
      expect((await settingsRequest(garcon, token, changed)).status).toBe(200);
      expect(await savedIdentity(garcon, token)).toEqual({ title: changed, version: before.version + 1 });
    } finally {
      try {
        await garcon?.stop();
      } finally {
        await rm(root, { recursive: true, force: true });
      }
    }
  }, 90_000);
});
