import { expect, test } from 'bun:test';
import { parseTicketWriteResult } from '../../../contract/ticket-records.js';
import type { ExecutorScriptPolicySnapshot, WorkspaceScriptPolicySnapshot } from '../../../contract/script-permissions.js';
import { runCli, setExecutorCliPolicy } from '../../support/cli-fixture.js';
import { backendsForTrace } from '../../support/execution-backend.js';
import { workspacePolicyRequest } from '../../support/garcon-script.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';

for (const executionBackend of backendsForTrace(['remote-controller-dials', 'remote-executor-dials'])) {
  test(`new defaults leave existing executors independent (${executionBackend})`, async () => {
    await withIntegrationFixture('cli-reviewed-defaults', async ({ client }) => {
      const workspaceRoute = '/api/v1/script-permissions/workspace';
      const executorRoute = `/api/v1/script-permissions/executors/${client.executorId}`;
      const workspace = () => client.get<WorkspaceScriptPolicySnapshot>(workspaceRoute);
      const executor = () => client.get<ExecutorScriptPolicySnapshot>(executorRoute);
      const before = await workspace();
      const initial = await executor();
      expect(initial.effectiveCliPermissions.rules.read_tickets).toBe('deny');
      await client.put(workspaceRoute, {
        ...workspacePolicyRequest(before),
        initialCli: { rules: { ...before.initialCli.rules, read_tickets: 'allow' }, scope: 'all-executors' },
      });
      expect(await executor()).toEqual(initial);
      const grant = {
        policyRevision: initial.policyRevision, script: { ...initial.script, scope: 'direct' },
        allowExecutorManagement: false,
        cliPermissions: { mode: 'custom', scope: 'this-executor', rules: { ...initial.effectiveCliPermissions.rules, read_tickets: 'allow' } },
      };
      const saved = await client.put<ExecutorScriptPolicySnapshot>(executorRoute, grant);
      expect(saved.script.scope).toBe('direct');
      expect(saved.effectiveCliPermissions).toMatchObject({ scope: 'this-executor', rules: { read_tickets: 'allow' } });
      expect(await rejectionOf(client.put(executorRoute, { ...grant, allowExecutorManagement: true })))
        .toMatchObject({ status: 409 });
      expect(await executor()).toEqual(saved);
    }, { executionBackend, windowsFinalTeardown: 'windows-ipc-forced' });
  }, 90_000);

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
      const setGrant = (enabled: boolean) => setExecutorCliPolicy(client, executorId, { mode: enabled ? 'full' : 'off' });

      expect(await read()).toEqual([]);
      const defaultDenial = await create('Denied before grant');
      expect(defaultDenial).toMatchObject({ exitCode: 3, stdout: '' });
      expect(defaultDenial.stderr).toContain('HTTP 403');
      expect(await read()).toEqual([]);

      const granted = await setGrant(true);
      expect(granted).toMatchObject({ cliPermissions: { mode: 'full' }, allowExecutorManagement: false });
      const admitted = await create('Admitted under the worker grant');
      expect(admitted, admitted.stderr).toMatchObject({ exitCode: 0 });
      const created = parseTicketWriteResult(JSON.parse(admitted.stdout)).ticket;
      expect(created).toMatchObject({ title: 'Admitted under the worker grant', createdBy: { kind: 'executor', executorId } });
      const afterGrant = await read();
      expect(afterGrant).toHaveLength(1);
      expect(afterGrant[0]).toMatchObject({ id: created.id, title: created.title, createdBy: created.createdBy });

      const revokedPolicy = await setGrant(false);
      const policyRoute = `/api/v1/script-permissions/executors/${executorId}`;
      const stale = await client.put(policyRoute, {
        policyRevision: granted.policyRevision,
        script: granted.script,
        cliPermissions: granted.cliPermissions,
        allowExecutorManagement: granted.allowExecutorManagement,
      }).then(() => null, (error: unknown) => error);
      expect(stale).toMatchObject({ status: 409 });
      const legacy = await client.patch(`/api/v1/executors/${executorId}`, { allowControllerCli: true })
        .then(() => null, (error: unknown) => error);
      expect(legacy).toMatchObject({ status: 409 });
      expect(await client.get<ExecutorScriptPolicySnapshot>(policyRoute)).toEqual(revokedPolicy);
      const revoked = await create('Denied after revocation');
      expect(revoked).toMatchObject({ exitCode: 3, stdout: '' });
      expect(revoked.stderr).toContain('HTTP 403');
      expect(await read()).toEqual(afterGrant);

      console.log(`CLI pairing: ${executionBackend}; one durable delegated ticket`);
    }, { executionBackend, projectRoots: 'separate', windowsFinalTeardown: 'windows-ipc-forced' });
  }, 90_000);
}
