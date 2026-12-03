import { expect, test } from 'bun:test';
import { parseTicketWriteResult } from '../../../contract/ticket-records.js';
import { cliImplementation, runCli, spawnCli } from '../../support/cli-fixture.js';
import { backendsForTrace } from '../../support/execution-backend.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';

for (const executionBackend of backendsForTrace(['remote-controller-dials', 'remote-executor-dials'])) {
  test(`CLI reaches the endpoint of its own role and keeps the delegated grant (${executionBackend})`, async () => {
    await withIntegrationFixture('cli-local-endpoint-pairing', async fixture => {
      const { client } = fixture;
      const executorId = client.executorId;
      const project = 'Synthetic endpoint pairing';
      const create = (title: string) => runCli(fixture, ['ticket', 'create', '--title', title, '--project', project, '--json'], 'executor');
      const read = async () => {
        const result = await runCli(fixture, ['ticket', 'list', '--project', project, '--json'], 'controller');
        expect(result, result.stderr).toMatchObject({ exitCode: 0, stderr: '' });
        return JSON.parse(result.stdout).items;
      };
      const setGrant = (allowControllerCli: boolean) => client.patch(`/api/v1/executors/${executorId}`, { allowControllerCli });

      expect(await read()).toEqual([]);
      const defaultDenial = await create('Denied before grant');
      expect(defaultDenial).toMatchObject({ exitCode: 3, stdout: '' });
      expect(defaultDenial.stderr).toContain('HTTP 403');
      expect(await read()).toEqual([]);

      await setGrant(true);
      const admitted = await create('Admitted under the worker grant');
      expect(admitted, admitted.stderr).toMatchObject({ exitCode: 0 });
      const created = parseTicketWriteResult(JSON.parse(admitted.stdout)).ticket;
      expect(created).toMatchObject({ title: 'Admitted under the worker grant', createdBy: { kind: 'executor', executorId } });
      const afterGrant = await read();
      expect(afterGrant).toHaveLength(1);
      expect(afterGrant[0]).toMatchObject({ id: created.id, title: created.title, createdBy: created.createdBy });

      if (cliImplementation('controller') !== cliImplementation('executor')) {
        const incompatible = spawnCli(['--config-dir', fixture.executionDirs.config, '--runtime', 'executor',
          'ticket', 'create', '--title', 'Wrong local transport', '--project', project, '--json'],
        { stdout: 'pipe', stderr: 'pipe' }, 'controller');
        const [code, stdout, stderr] = await Promise.all([
          incompatible.exited, new Response(incompatible.stdout).text(), new Response(incompatible.stderr).text(),
        ]);
        expect(code).toBe(3);
        expect(stdout).toBe('');
        expect(stderr).toMatch(cliImplementation('controller') === 'original' ? /no executor runtime file/ : /CLI endpoint is absent/);
        expect(await read()).toEqual(afterGrant);
      }

      await setGrant(false);
      const revoked = await create('Denied after revocation');
      expect(revoked).toMatchObject({ exitCode: 3, stdout: '' });
      expect(revoked.stderr).toContain('HTTP 403');
      expect(await read()).toEqual(afterGrant);

      console.log(`CLI pairing: ${executionBackend}, controller=${cliImplementation('controller')}, executor=${cliImplementation('executor')}; one durable delegated ticket`);
    }, { executionBackend, projectRoots: 'separate', windowsFinalTeardown: 'windows-ipc-forced' });
  }, 90_000);
}
