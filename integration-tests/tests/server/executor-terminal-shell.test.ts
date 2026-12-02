import { expect, test } from 'bun:test';
import { chmod, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import type { TerminalCreateResponse, TerminalListResponse } from '../../../common/terminal.js';
import { backendsForTrace } from '../../support/execution-backend.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';

for (const backend of backendsForTrace(['in-process', 'remote-controller-dials', 'remote-executor-dials'])) {
  // The PTY child cannot report a failed exec, so a shell whose interpreter is missing is created
  // and then exits at once, where a missing or non-executable shell is refused.
  test.skipIf(process.platform === 'win32')(`a terminal shell whose interpreter is missing exits at once with code 1 (${backend})`, async () => {
    const shellDirectory = await mkdtemp(join(tmpdir(), 'garcon-terminal-shell-'));
    const shell = join(shellDirectory, 'shell');
    await writeFile(shell, '#!/nonexistent/interpreter\n');
    await chmod(shell, 0o755);
    try {
      await withIntegrationFixture(`terminal-shell-${backend}`, async ({ client, executionDirs }) => {
        const executorId = client.executorId;
        const list = () => client.get<TerminalListResponse>(`/api/v1/terminals?executorId=${executorId}`);
        const { terminal } = await client.post<TerminalCreateResponse>('/api/v1/terminals', {
          executorId, expectedTerminalRuntimeId: (await list()).terminalRuntimeId, requestId: 'missing-interpreter',
          requestedInitialWorkingDirectory: executionDirs.project,
        });
        expect(terminal.processStatus).toBe('running');
        let current = terminal;
        while (current.processStatus !== 'exited') {
          await Bun.sleep(20);
          current = (await list()).terminals.find(item => item.terminalId === terminal.terminalId)!;
        }
        expect(current).toMatchObject({ processStatus: 'exited', exitCode: 1 });
        await client.delete('/api/v1/terminals', { terminalId: terminal.terminalId, requestId: 'missing-interpreter-close' });
      }, { executionBackend: backend, projectRoots: 'separate', serverEnvironment: { GARCON_TERMINAL_SHELL: shell } });
    } finally {
      await rm(shellDirectory, { recursive: true, force: true });
    }
  }, 60_000);
}
