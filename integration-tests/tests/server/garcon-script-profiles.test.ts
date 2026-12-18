import { expect, test } from 'bun:test';
import {
  SCRIPT_PERMISSION_KEYS, type ChatScriptPolicySnapshot, type ExecutorScriptPolicySnapshot,
  type ScriptPermissionProfileChange, type ScriptProfileRules, type SetScriptPermissionProfileRequest,
  type WorkspaceScriptPolicySnapshot,
} from '../../../contract/script-permissions.js';
import { withTimeout } from '../../support/deferred.js';
import { backendsForTrace } from '../../support/execution-backend.js';
import { workspacePolicyRequest } from '../../support/garcon-script.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';

const workspacePath = '/api/v1/script-permissions/workspace';
const profilePath = '/api/v1/script-permissions/workspace/profile';
const chatPolicyPath = '/api/v1/chats/script-permissions';

function workspacePolicyFields(snapshot: WorkspaceScriptPolicySnapshot) {
  const {
    masterEnabled, scriptPolicyConfigured, scriptsEnabled, scriptDefaults, localScriptLimits, cliDefaults,
    resolvedScriptDefaults,
  } = snapshot;
  return { masterEnabled, scriptPolicyConfigured, scriptsEnabled, scriptDefaults, localScriptLimits, cliDefaults, resolvedScriptDefaults };
}

for (const executionBackend of backendsForTrace(['local', 'remote-controller-dials', 'remote-executor-dials'])) {
  test(`script profiles persist, refuse stale revisions and keep applied copies independent (${executionBackend})`, async () => {
    await withIntegrationFixture(`script-profiles-${executionBackend}`, async fixture => {
      const { client, directAgents, executionDirs, fakeProviders } = fixture;
      const putProfile = (policyRevision: string, change: ScriptPermissionProfileChange) =>
        client.put<WorkspaceScriptPolicySnapshot>(profilePath, {
          policyRevision, change,
        } satisfies SetScriptPermissionProfileRequest);
      const chatId = fixture.newChatId();
      const prompt = 'Synthetic profile policy chat.';
      const held = fakeProviders.openAi.holdNext({ lastUserText: prompt });
      const turn = await client.startDirectChat({
        chatId, content: prompt, projectPath: executionDirs.project, agent: directAgents.openAi,
      });
      await withTimeout(held.received, 20_000, () => 'The synthetic profile chat prompt never reached the model.');
      expect(held.releaseText('Synthetic profile chat reply.')).toBe(true);
      expect((await client.waitForTurnTerminal(chatId, turn.turnId)).type).toBe('agent-run-finished');
      const initial = await client.get<WorkspaceScriptPolicySnapshot>(workspacePath);
      expect(initial.masterEnabled).toBe(true);
      expect(initial.scriptPolicyConfigured).toBe(false);
      expect(initial.scriptsEnabled).toBe(false);
      expect(initial.profiles).toEqual([]);
      expect(initial.builtInProfiles.map(profile => profile.id)).toEqual(['read-only', 'user', 'delegator', 'admin']);
      expect(initial.builtInProfiles.map(profile => profile.name)).toEqual(['Read-only', 'User', 'Delegator', 'Admin']);
      const ruleKeys = [...SCRIPT_PERMISSION_KEYS].sort();
      for (const profile of initial.builtInProfiles) {
        expect(Object.keys(profile.rules).sort()).toEqual(ruleKeys);
        for (const key of ['chat_id', 'persist', 'list_children'] as const) expect(profile.rules[key]).not.toBe('ask');
      }
      const builtIn = (id: string) => {
        const profile = initial.builtInProfiles.find(candidate => candidate.id === id);
        if (!profile) throw new Error(`Missing built-in profile ${id}`);
        return profile;
      };
      expect(builtIn('read-only').rules).toMatchObject({
        chat_id: 'allow', persist: 'deny', add_row: 'deny', list_children: 'allow', start_chat: 'deny',
        send_message: 'deny', read_tickets: 'allow', list_chats: 'ask', search_transcripts: 'ask',
      });
      expect(builtIn('user').rules).toMatchObject({
        persist: 'allow', add_row: 'allow', start_chat: 'ask', reply_parent: 'allow', send_message: 'allow',
        write_tickets: 'ask', retire_child: 'deny', read_chat_details: 'ask', list_chats: 'ask',
      });
      expect(builtIn('delegator').rules).toMatchObject({
        start_chat: 'allow', resume_chat: 'allow', stop_chat: 'allow', watch_turns: 'allow', retire_child: 'ask',
        copy_history: 'ask', change_target: 'ask', delete_chat: 'ask', schedule: 'ask', write_tickets: 'ask',
        list_chats: 'ask', manage_chats: 'ask', export_chat: 'ask', fork_chat: 'ask',
      });
      expect(Object.values(builtIn('admin').rules).every(value => value === 'allow')).toBe(true);
      expect(Object.keys(initial.resolvedScriptDefaults).sort()).toEqual(ruleKeys);
      expect(initial.resolvedScriptDefaults).toMatchObject({
        chat_id: 'allow', list_chats: 'deny', schedule: 'ask', delete_chat: 'ask', add_row: 'deny',
      });
      for (const key of SCRIPT_PERMISSION_KEYS) {
        const value = initial.scriptDefaults[key];
        if (value !== undefined) expect(initial.resolvedScriptDefaults[key]).toBe(value);
      }
      const readChatPolicy = () => client.get<ChatScriptPolicySnapshot>(`${chatPolicyPath}?chatId=${chatId}`);
      const expectChatPolicy = async (expected: ChatScriptPolicySnapshot) => {
        const current = await readChatPolicy();
        expect(current.effective).toEqual(expected.effective);
        expect(current.policyRevision).toBe(expected.policyRevision);
        expect(current.scriptPermissions).toEqual(expected.scriptPermissions);
      };
      const chatPolicy = await readChatPolicy();
      expect(chatPolicy.effective.add_row).toEqual({ value: 'deny', globalValue: 'deny', constraint: 'workspace-disabled' });

      const executorRoute = `/api/v1/script-permissions/executors/${client.executorId}`;
      const readExecutorPolicy = () => client.get<ExecutorScriptPolicySnapshot>(executorRoute);
      const expectExecutorPolicy = async (expected: ExecutorScriptPolicySnapshot) => {
        const current = await readExecutorPolicy();
        expect(current.cliPermissions).toEqual(expected.cliPermissions);
        expect(current.effectiveCliPermissions).toEqual(expected.effectiveCliPermissions);
        expect(current.allowExecutorManagement).toBe(expected.allowExecutorManagement);
        expect(current.scriptLimits).toEqual(expected.scriptLimits);
      };
      const executorBefore = client.executorId === 'local' ? null : await readExecutorPolicy();

      const supportRules: ScriptProfileRules = { ...builtIn('admin').rules, delete_chat: 'deny', list_chats: 'ask' };
      const firstId = crypto.randomUUID();
      const secondId = crypto.randomUUID();
      const created = await putProfile(initial.policyRevision, {
        kind: 'create', profile: { id: firstId, name: '  Support  ', rules: supportRules },
      });
      expect(created.policyRevision).not.toBe(initial.policyRevision);
      expect(created.profiles).toEqual([{ id: firstId, name: 'Support', rules: supportRules }]);
      expect(workspacePolicyFields(created)).toEqual(workspacePolicyFields(initial));
      expect(created.builtInProfiles).toEqual(initial.builtInProfiles);
      expect(created.masterEnabled).toBe(true);
      expect(created.scriptsEnabled).toBe(false);
      expect(created.scriptPolicyConfigured).toBe(false);
      expect(await client.get<WorkspaceScriptPolicySnapshot>(workspacePath)).toEqual(created);
      expect(await rejectionOf(client.put(workspacePath, { ...workspacePolicyRequest(initial), scriptsEnabled: true })))
        .toMatchObject({ status: 409, body: { errorCode: 'SCRIPT_POLICY_CHANGED', retryable: false } });
      expect(await client.get<WorkspaceScriptPolicySnapshot>(workspacePath)).toEqual(created);
      await expectChatPolicy(chatPolicy);
      if (executorBefore) await expectExecutorPolicy(executorBefore);

      const copied = await putProfile(created.policyRevision, {
        kind: 'create', profile: { id: secondId, name: 'Support Copy', rules: supportRules },
      });
      expect(copied.profiles).toEqual([
        { id: firstId, name: 'Support', rules: supportRules },
        { id: secondId, name: 'Support Copy', rules: supportRules },
      ]);
      expect(workspacePolicyFields(copied)).toEqual(workspacePolicyFields(initial));
      const updatedRules: ScriptProfileRules = { ...supportRules, send_message: 'deny', list_chats: 'allow' };
      const updated = await putProfile(copied.policyRevision, {
        kind: 'update', profile: { id: firstId, name: 'Support Team', rules: updatedRules },
      });
      expect(updated.profiles).toEqual([
        { id: firstId, name: 'Support Team', rules: updatedRules },
        { id: secondId, name: 'Support Copy', rules: supportRules },
      ]);
      expect(workspacePolicyFields(updated)).toEqual(workspacePolicyFields(initial));
      expect(updated.scriptPolicyConfigured).toBe(false);

      const staleRevision = created.policyRevision;
      const staleChanges: ScriptPermissionProfileChange[] = [
        { kind: 'create', profile: { id: crypto.randomUUID(), name: 'Stale Profile', rules: supportRules } },
        { kind: 'update', profile: { id: firstId, name: 'Stale Rename', rules: supportRules } },
        { kind: 'delete', id: secondId },
      ];
      for (const change of staleChanges) {
        expect(await rejectionOf(putProfile(staleRevision, change)))
          .toMatchObject({ status: 409, body: { errorCode: 'SCRIPT_POLICY_CHANGED', retryable: false } });
      }
      expect(await client.get<WorkspaceScriptPolicySnapshot>(workspacePath)).toEqual(updated);

      for (const key of ['chat_id', 'persist', 'list_children'] as const) {
        const rules = { ...supportRules, [key]: 'ask' };
        expect(await rejectionOf(client.put(profilePath, {
          policyRevision: updated.policyRevision,
          change: { kind: 'create', profile: { id: crypto.randomUUID(), name: 'Unsupported Ask', rules } },
        }))).toMatchObject({ status: 400, body: { errorCode: 'VALIDATION_FAILED', retryable: false } });
      }
      expect(await rejectionOf(client.put(profilePath, {
        policyRevision: updated.policyRevision,
        change: {
          kind: 'update',
          profile: { id: firstId, name: 'Support Team', rules: { ...supportRules, send_message: 'global' } },
        },
      }))).toMatchObject({ status: 400, body: { errorCode: 'VALIDATION_FAILED', retryable: false } });
      expect(await rejectionOf(client.put(workspacePath, {
        ...workspacePolicyRequest(updated), scriptDefaults: { persist: 'ask' },
      }))).toMatchObject({ status: 400, body: { errorCode: 'VALIDATION_FAILED', retryable: false } });
      expect(await client.get<WorkspaceScriptPolicySnapshot>(workspacePath)).toEqual(updated);
      if (executorBefore) await expectExecutorPolicy(executorBefore);

      const cliDefaults = { rules: { chat_metadata: 'allow' as const }, scope: 'this-executor' as const };
      const cliSaved = await client.put<WorkspaceScriptPolicySnapshot>(workspacePath, {
        ...workspacePolicyRequest(updated), cliDefaults,
      });
      expect(cliSaved.policyRevision).not.toBe(updated.policyRevision);
      expect(cliSaved.masterEnabled).toBe(true);
      expect(cliSaved.scriptsEnabled).toBe(false);
      expect(cliSaved.scriptPolicyConfigured).toBe(false);
      expect(cliSaved.scriptDefaults).toEqual(updated.scriptDefaults);
      expect(cliSaved.resolvedScriptDefaults).toEqual(updated.resolvedScriptDefaults);
      expect(cliSaved.cliDefaults).toEqual(cliDefaults);
      expect(cliSaved.profiles).toEqual(updated.profiles);
      expect(cliSaved.builtInProfiles).toEqual(updated.builtInProfiles);
      expect(await client.get<WorkspaceScriptPolicySnapshot>(workspacePath)).toEqual(cliSaved);
      await expectChatPolicy(chatPolicy);
      const executorAfterCli = executorBefore ? await readExecutorPolicy() : null;

      const applied = await client.put<WorkspaceScriptPolicySnapshot>(workspacePath, {
        ...workspacePolicyRequest(cliSaved), scriptDefaults: { ...updatedRules }, configureScriptPolicy: true,
      });
      expect(applied.policyRevision).not.toBe(cliSaved.policyRevision);
      expect(applied.masterEnabled).toBe(true);
      expect(applied.scriptsEnabled).toBe(false);
      expect(applied.scriptPolicyConfigured).toBe(true);
      expect(applied.scriptDefaults).toEqual(updatedRules);
      expect(applied.resolvedScriptDefaults).toEqual(updatedRules);
      expect(applied.profiles).toEqual(updated.profiles);
      const appliedChat = await readChatPolicy();
      expect(appliedChat.policyRevision).not.toBe(chatPolicy.policyRevision);
      expect(appliedChat.effective.add_row).toEqual({ value: 'allow', globalValue: 'allow' });
      expect(appliedChat.effective.send_message).toEqual({ value: 'deny', globalValue: 'deny' });
      expect(appliedChat.effective.list_chats).toEqual({ value: 'deny', globalValue: 'allow', constraint: 'executor-limit' });
      if (executorAfterCli) await expectExecutorPolicy(executorAfterCli);

      const editedRules: ScriptProfileRules = { ...updatedRules, add_row: 'deny', send_message: 'allow' };
      const afterEdit = await putProfile(applied.policyRevision, {
        kind: 'update', profile: { id: firstId, name: 'Support Team', rules: editedRules },
      });
      expect(afterEdit.policyRevision).not.toBe(applied.policyRevision);
      expect(afterEdit.profiles).toEqual([
        { id: firstId, name: 'Support Team', rules: editedRules },
        { id: secondId, name: 'Support Copy', rules: supportRules },
      ]);
      expect(afterEdit.scriptDefaults).toEqual(updatedRules);
      expect(afterEdit.resolvedScriptDefaults).toEqual(updatedRules);
      expect(afterEdit.scriptPolicyConfigured).toBe(true);
      expect(afterEdit.scriptsEnabled).toBe(false);
      await expectChatPolicy(appliedChat);
      if (executorAfterCli) await expectExecutorPolicy(executorAfterCli);

      const afterDeleteCopy = await putProfile(afterEdit.policyRevision, { kind: 'delete', id: secondId });
      expect(afterDeleteCopy.profiles).toEqual([{ id: firstId, name: 'Support Team', rules: editedRules }]);
      expect(afterDeleteCopy.scriptDefaults).toEqual(updatedRules);
      expect(afterDeleteCopy.resolvedScriptDefaults).toEqual(updatedRules);
      expect(afterDeleteCopy.scriptPolicyConfigured).toBe(true);
      expect(afterDeleteCopy.scriptsEnabled).toBe(false);
      await expectChatPolicy(appliedChat);

      const afterDelete = await putProfile(afterDeleteCopy.policyRevision, { kind: 'delete', id: firstId });
      expect(afterDelete.profiles).toEqual([]);
      expect(afterDelete.scriptDefaults).toEqual(updatedRules);
      expect(afterDelete.resolvedScriptDefaults).toEqual(updatedRules);
      expect(afterDelete.scriptPolicyConfigured).toBe(true);
      expect(afterDelete.scriptsEnabled).toBe(false);
      await expectChatPolicy(appliedChat);
      expect(await client.get<WorkspaceScriptPolicySnapshot>(workspacePath)).toEqual(afterDelete);
    }, { executionBackend, projectRoots: 'separate' });
  }, 60_000);
}
