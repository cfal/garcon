import { expect, test } from 'bun:test';
import { GPT_6_2_SOL_MODEL } from '../../../contract/models.js';
import type { ChatScriptPolicySnapshot } from '../../../contract/script-permissions.js';
import { claudeText } from '../../support/fake-claude-model.js';
import { codexAssistantMessage } from '../../support/fake-codex-model.js';
import {
  prepareScriptWorkspace, resultFromModelInput, scriptKeywords, setExecutorScriptRules, waitForApproval,
} from '../../support/garcon-script.js';
import { type IntegrationFixture, withIntegrationFixture } from '../../support/integration-fixture.js';
import { LIVE_TURN_TIMEOUT_MS } from '../../support/live-agent.js';
import { liveClaudeRunRequest, liveClaudeStartRequest } from '../../support/live-claude.js';
import { startScriptedClaudeTestEnvironment } from '../../support/scripted-claude.js';
import { startScriptedCodexTestEnvironment } from '../../support/scripted-codex.js';

const route = '/api/v1/chats/script-permissions';
const acknowledged = 'Synthetic receipt acknowledged.';
type Receipt = Record<string, unknown>;
type Read = () => Promise<ChatScriptPolicySnapshot>;

function script(source: string) {
  return `<garcon-script>\n${source}\n</garcon-script>`;
}

function start(prompt: string) {
  return script(`return start_chat(${scriptKeywords({
    prompt, agent_id: 'codex', model: GPT_6_2_SOL_MODEL,
  })})`);
}

function asks(prompt: string) {
  return (request: { userTexts: readonly string[] }) => request.userTexts.includes(prompt);
}

function watchApprovals(read: Read, observe: (pending: boolean) => void) {
  let active = true;
  let failure: unknown;
  const seen = (async () => {
    while (active) {
      try {
        const pending = Boolean((await read()).approval);
        observe(pending);
        if (pending) return true;
      } catch (error) {
        failure = error;
        return false;
      }
      await Bun.sleep(20);
    }
    return false;
  })();
  return async () => {
    active = false;
    const pending = await seen;
    if (failure) throw failure;
    return pending;
  };
}

function parent(
  fixture: IntegrationFixture, chatId: string,
  claude: Awaited<ReturnType<typeof startScriptedClaudeTestEnvironment>>,
) {
  const { client } = fixture;
  const read: Read = () => client.get<ChatScriptPolicySnapshot>(`${route}?chatId=${chatId}`);
  const receipts: Receipt[] = [];
  const replyInputs: string[] = [];
  let approvalPending = false;
  const open = async (mode: 'default' | 'bypassPermissions') => {
    claude.model.scriptTurn([claudeText('Synthetic team opened.')]);
    await client.startChat({
      ...liveClaudeStartRequest({
        chatId, projectPath: fixture.executionDirs.project,
        command: 'Synthetic cross-integration team', permissionMode: mode,
      }),
      model: 'haiku',
    });
    await client.waitForProcessing(chatId, false);
  };
  return {
    chatId,
    open,
    read,
    receipts,
    replyInputs,
    children: async () => (await client.listChats()).sessions.filter(chat => chat.parentChatId === chatId),
    script: (source: string) => claude.model.scriptTurn([claudeText(source)]),
    answer: () => claude.model.scriptTurn((request) => {
      receipts.push(resultFromModelInput(request.lastUserText));
      return [claudeText(acknowledged)];
    }),
    replyTurn: (source: string) => claude.model.scriptTurn((request) => {
      replyInputs.push(request.lastUserText);
      return [claudeText(source)];
    }),
    run: async (command: string) => {
      await client.waitForProcessing(chatId, false);
      const { permissionMode: _saved, ...request } = liveClaudeRunRequest({ chatId, command });
      return client.runChat({ ...request, model: 'haiku' });
    },
    watch: () => watchApprovals(read, (pending) => { approvalPending = pending; }),
    approval: async () => {
      const approval = await waitForApproval(read).catch((error: unknown) => {
        throw new Error(`${error instanceof Error ? error.message : error}; receipts ${JSON.stringify(receipts)}`);
      });
      expect(approval.operation.summary).toBe('Start a delegated child');
      expect(approval.allowsSession).toBe(false);
      return approval;
    },
    decide: (approvalId: string, decision: 'allow-once' | 'deny') =>
      client.post(`${route}/decision`, { chatId, approvalId, decision }),
    settled: async (count: number, waiting: string) => {
      const deadline = Date.now() + LIVE_TURN_TIMEOUT_MS;
      while (receipts.length < count) {
        if (Date.now() > deadline) {
          throw new Error(`${waiting}; approval pending: ${approvalPending}; receipts ${JSON.stringify(receipts)}`);
        }
        await Bun.sleep(25);
      }
      return receipts[count - 1]!;
    },
  };
}

test('a bypass parent follows change_target when it starts another integration', async () => {
  const claude = await startScriptedClaudeTestEnvironment();
  try {
    const codex = await startScriptedCodexTestEnvironment({ model: GPT_6_2_SOL_MODEL });
    try {
      await withIntegrationFixture('script-unrestricted-parent', async fixture => {
        const { client } = fixture;
        const deliveries: unknown[] = [];
        for (let index = 0; index < 2; index++) {
          codex.model.scriptTurnMatching('reply acknowledged',
            (request) => request.lastUserText.startsWith('<garcon-script-result>'),
            (request) => {
              deliveries.push(resultFromModelInput(request.lastUserText).value);
              return [codexAssistantMessage('Synthetic reply acknowledged.')];
            });
        }
        const reply = (prompt: string) => codex.model.scriptHeldTurnMatching(`reply to ${prompt}`, asks(prompt),
          [codexAssistantMessage(script('return reply_parent("Synthetic review findings")'))]);
        const completes = (prompt: string) => codex.model.scriptTurnMatching(`finish ${prompt}`, asks(prompt),
          [codexAssistantMessage('Synthetic review complete.')]);

        const bypass = parent(fixture, fixture.newChatId(), claude);
        await bypass.open('bypassPermissions');
        const firstReply = reply('Synthetic first codex review');
        completes('Synthetic second codex review');
        bypass.script(start('Synthetic first codex review'));
        bypass.answer();
        bypass.replyTurn(start('Synthetic second codex review'));
        bypass.answer();
        const noApproval = bypass.watch();
        await bypass.run('Synthetic interactive review request');
        expect((await bypass.settled(1, 'Missing the interactive start receipt')).status).toBe('ok');
        await client.waitForProcessing(bypass.chatId, false);
        firstReply.release();
        expect((await bypass.settled(2, 'Missing the unattended start receipt')).status).toBe('ok');
        expect(await noApproval()).toBe(false);
        expect(bypass.replyInputs[0]).toMatch(/^Reply from child chat /);
        expect(await bypass.children()).toHaveLength(2);
        expect(await bypass.read()).toMatchObject({ approval: null, sessionGrants: [] });

        const plain = parent(fixture, fixture.newChatId(), claude);
        await plain.open('default');
        plain.script(start('Synthetic third codex review'));
        plain.answer();
        await plain.run('Synthetic default-mode review request');
        const asked = await plain.approval();
        await plain.decide(asked.approvalId, 'deny');
        expect(await plain.settled(1, 'Missing the refused default receipt')).toMatchObject({
          status: 'error', error: { function: 'start_chat', code: 'USER_DENIED' },
        });
        expect(await plain.children()).toHaveLength(0);

        await setExecutorScriptRules(fixture, { change_target: 'ask' });
        const secondReply = reply('Synthetic fourth codex review');
        bypass.script(start('Synthetic fourth codex review'));
        bypass.answer();
        await bypass.run('Synthetic asked review request');
        await bypass.decide((await bypass.approval()).approvalId, 'allow-once');
        expect((await bypass.settled(3, 'Missing the approved receipt')).status).toBe('ok');
        bypass.replyTurn(start('Synthetic fifth codex review'));
        bypass.answer();
        await client.waitForProcessing(bypass.chatId, false);
        const noUnattendedApproval = bypass.watch();
        secondReply.release();
        expect(await bypass.settled(4, 'Missing the unattended refusal')).toMatchObject({
          status: 'error', error: { function: 'start_chat', code: 'PERMISSION_DENIED' },
        });
        expect(await noUnattendedApproval()).toBe(false);
        expect(bypass.replyInputs[1]).toMatch(/^Reply from child chat /);
        expect(await bypass.children()).toHaveLength(3);
        expect(await bypass.read()).toMatchObject({ approval: null, sessionGrants: [] });
        const deliveriesDue = Date.now() + LIVE_TURN_TIMEOUT_MS;
        while (deliveries.length < 2 && Date.now() < deliveriesDue) await Bun.sleep(25);
        expect(deliveries).toEqual([
          expect.objectContaining({ delivery: 'started' }),
          expect.objectContaining({ delivery: 'started' }),
        ]);
        claude.model.assertSettled();
        codex.model.assertSettled();
      }, {
        serverEnvironment: { ...claude.serverEnvironment, ...codex.serverEnvironment },
        prepareWorkspace: codex.prepareWorkspace,
        prepareControllerWorkspace: prepareScriptWorkspace({ change_target: 'allow' }),
      });
    } finally {
      await codex.dispose();
    }
  } finally {
    claude.dispose();
  }
}, 240_000);
