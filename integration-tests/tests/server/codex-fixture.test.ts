import { expect, test } from 'bun:test';
import { access, mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, sep } from 'node:path';
import { fileURLToPath } from 'node:url';
import { rejectionOf } from '../../support/promise-assertions.js';

async function waitForFile(path: string): Promise<void> {
  const deadline = Date.now() + 5_000;
  while (Date.now() < deadline) {
    if (await access(path).then(() => true, () => false)) return;
    await Bun.sleep(10);
  }
  throw new Error(`Timed out waiting for ${path}`);
}

test('publishes a complete Codex approval response before exposing its path', async () => {
  const root = await mkdtemp(join(tmpdir(), 'codex-response-publication-'));
  const codexHome = join(root, 'home');
  await mkdir(codexHome, { recursive: true });
  const held = join(root, 'write-held');
  const release = join(root, 'write-release');
  const control = 'approval.request.json';
  const response = join(root, `${control}.response.json`);
  const child = Bun.spawn([
    process.execPath,
    '--preload', fileURLToPath(new URL('../../support/hold-codex-response-write.ts', import.meta.url)),
    fileURLToPath(new URL('../../support/fake-codex-app-server.ts', import.meta.url)),
  ], {
    env: {
      CODEX_HOME: codexHome,
      INTEGRATION_CODEX_ROUTING_CONTROL_DIR: root,
      INTEGRATION_CODEX_WRITE_HELD: held,
      INTEGRATION_CODEX_WRITE_RELEASE: release,
    },
    stdin: 'pipe', stdout: 'pipe', stderr: 'pipe',
  });
  const stderr = new Response(child.stderr).text();
  const lines = child.stdout.pipeThrough(new TextDecoderStream());
  const reader = lines.getReader();
  let output = '';
  const send = (message: unknown) => child.stdin.write(`${JSON.stringify(message)}\n`);
  try {
    send({ id: 1, method: 'thread/start', params: { cwd: root } });
    while (!output.includes('\n')) {
      const chunk = await reader.read();
      if (chunk.done) throw new Error(`Codex fixture exited before thread creation: ${await stderr}`);
      output += chunk.value;
    }
    const thread = JSON.parse(output.split('\n')[0]).result.thread;
    send({ id: 2, method: 'turn/start', params: { threadId: thread.id, input: [] } });
    await writeFile(join(root, control), JSON.stringify({ target: 'started', requestId: 42, command: 'synthetic command' }));
    await waitForFile(join(root, `${control}.sent`));
    send({ id: 42, result: { decision: 'decline' } });
    await waitForFile(held);
    expect(await rejectionOf(access(response))).toMatchObject({ code: 'ENOENT' });
    await writeFile(release, 'release');
    await waitForFile(response);
    expect(JSON.parse(await readFile(response, 'utf8'))).toEqual({ result: { decision: 'decline' }, error: null });
  } finally {
    await writeFile(release, 'release');
    child.stdin.end();
    child.kill('SIGKILL');
    await child.exited;
    await reader.cancel();
    await stderr;
    await rm(root, { recursive: true, force: true });
  }
});

test('refuses a set CODEX_HOME that does not exist or is not a directory with Codex messages', async () => {
  const root = await mkdtemp(join(tmpdir(), 'codex-home-refusal-'));
  const fake = fileURLToPath(new URL('../../support/fake-codex-app-server.ts', import.meta.url));
  try {
    const missing = join(root, 'missing-codex-home');
    const missingResult = Bun.spawnSync([process.execPath, fake], {
      env: { HOME: root, CODEX_HOME: missing },
    });
    expect(missingResult.exitCode).not.toBe(0);
    expect(missingResult.stderr.toString()).toContain(
      `CODEX_HOME points to ${JSON.stringify(missing)}, but that path does not exist`,
    );

    const filePath = join(root, 'not-a-folder');
    await writeFile(filePath, 'synthetic file');
    const fileResult = Bun.spawnSync([process.execPath, fake], {
      env: { HOME: root, CODEX_HOME: filePath },
    });
    expect(fileResult.exitCode).not.toBe(0);
    expect(fileResult.stderr.toString()).toContain(
      `CODEX_HOME points to ${JSON.stringify(filePath)}, but that path is not a directory`,
    );
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test('uses HOME/.codex for unset or empty CODEX_HOME and creates it only when writing a thread', async () => {
  const fake = fileURLToPath(new URL('../../support/fake-codex-app-server.ts', import.meta.url));
  for (const value of [undefined, ''] as const) {
    const root = await mkdtemp(join(tmpdir(), 'codex-default-home-'));
    const defaultHome = join(root, '.codex');
    const logPath = join(root, 'starts.jsonl');
    const child = Bun.spawn([process.execPath, fake], {
      env: {
        HOME: root,
        ...(value === undefined ? {} : { CODEX_HOME: value }),
        INTEGRATION_CODEX_THREAD_STARTS_LOG: logPath,
      },
      stdin: 'pipe', stdout: 'pipe', stderr: 'pipe',
    });
    const stderr = new Response(child.stderr).text();
    const lines = child.stdout.pipeThrough(new TextDecoderStream());
    const reader = lines.getReader();
    let output = '';
    const nextMessage = async () => {
      while (!output.includes('\n')) {
        const chunk = await reader.read();
        if (chunk.done) throw new Error(`Codex fixture exited early: ${await stderr}`);
        output += chunk.value;
      }
      const newline = output.indexOf('\n');
      const line = output.slice(0, newline);
      output = output.slice(newline + 1);
      return JSON.parse(line);
    };
    try {
      child.stdin.write(`${JSON.stringify({ id: 1, method: 'initialize', params: {} })}\n`);
      const initialized = await nextMessage();
      expect(initialized.result.codexHome).toBe(defaultHome);
      expect(await rejectionOf(access(defaultHome))).toMatchObject({ code: 'ENOENT' });

      child.stdin.write(`${JSON.stringify({ id: 2, method: 'thread/start', params: { cwd: root } })}\n`);
      const started = await nextMessage();
      expect(started.result.thread.path.startsWith(`${join(defaultHome, 'sessions')}${sep}`)).toBe(true);
      await access(started.result.thread.path);

      const records = (await readFile(logPath, 'utf8')).trim().split('\n').map((line) => JSON.parse(line));
      expect(records).toEqual([{
        threadId: started.result.thread.id,
        hasCodexHome: value !== undefined,
        codexHome: value ?? null,
        modelProvider: 'openai',
      }]);
    } finally {
      child.stdin.end();
      child.kill('SIGKILL');
      await child.exited;
      await reader.cancel().catch(() => {});
      await stderr;
      await rm(root, { recursive: true, force: true });
    }
  }
});
