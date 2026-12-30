import { describe, expect, test } from 'bun:test';
import { access, appendFile, chmod, rm, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { assistantContents, userContents } from '../../support/chat-assertions.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { reloadFromNativeHistory } from '../../support/live-agent.js';
import { waitForPersistedChat } from '../../support/persisted-chat.js';
import { rejectionOf } from '../../support/promise-assertions.js';

const PROFILE = 'launcher-chosen-claude-profile';
const PROMPT = 'session-file-baseline';
const EXTERNAL = 'synthetic-output-written-outside-garcon';
const MISSING_FILE = "The agent's session file for this chat was not found. Let a turn finish in this chat and fork again, or fork without the native session.";

describe('Claude session file reported by the CLI', () => {
  test('stores the session file of a Claude folder Garcon did not choose, then forks and reloads from it', async () => {
    const environment: Record<string, string> = {};
    let profileDirectory = '';

    await withIntegrationFixture('claude-session-file', async (fixture) => {
      const claude = (await fixture.client.listAgentCatalog()).agents.find(
        (agent) => agent.id === 'claude',
      );
      if (!claude) throw new Error('Claude integration is missing from the agent catalog.');
      const chatId = fixture.newChatId();
      const initial = await fixture.client.startChat({
        origin: 'interactive',
        clientRequestId: crypto.randomUUID(),
        clientMessageId: crypto.randomUUID(),
        chatId,
        agentId: claude.id,
        projectPath: fixture.executionDirs.project,
        model: claude.defaultModel,
        permissionMode: 'default',
        thinkingMode: 'none',
        agentSettings: claude.defaultSettings,
        command: PROMPT,
      });
      expect((await fixture.client.waitForTurnTerminal(chatId, initial.turnId)).type)
        .toBe('agent-run-finished');

      const inProfile = (id: string) => waitForPersistedChat({
        directories: fixture.dirs,
        chatId: id,
        select: (chat) => {
          const path = chat.nativeSession?.value.path;
          return typeof path === 'string' && path.startsWith(`${profileDirectory}/`)
            ? { ...chat, path }
            : null;
        },
        timeoutMessage: `Chat ${id} did not store the session file of the Claude profile its CLI chose.`,
      });
      const binding = await inProfile(chatId);
      await access(binding.path);

      const forkId = fixture.newChatId();
      await fixture.client.forkChat({ sourceChatId: chatId, chatId: forkId });
      const fork = await fixture.client.getMessages(forkId);
      expect(userContents(fork.messages)).toEqual([PROMPT]);
      expect(assistantContents(fork.messages)).toContain(`echo:${PROMPT}`);
      const forkBinding = await inProfile(forkId);
      expect(forkBinding.agentSessionId).not.toBe(binding.agentSessionId);
      await access(forkBinding.path);

      await appendFile(binding.path, `${JSON.stringify({
        sessionId: binding.agentSessionId,
        type: 'assistant',
        uuid: '00000000-0000-4000-8000-000000000031',
        timestamp: '2099-01-01T00:00:00.000Z',
        cwd: fixture.executionDirs.project,
        message: { role: 'assistant', content: [{ type: 'text', text: EXTERNAL }] },
      })}\n`, 'utf8');
      await reloadFromNativeHistory(fixture, chatId);
      const reloaded = await fixture.client.getMessages(chatId);
      expect(userContents(reloaded.messages)).toEqual([PROMPT]);
      expect(assistantContents(reloaded.messages)).toEqual([`echo:${PROMPT}`, EXTERNAL]);

      await rm(binding.path);
      const withoutFileId = fixture.newChatId();
      const withoutFile = { sourceChatId: chatId, chatId: withoutFileId };
      expect(await rejectionOf(fixture.client.forkChat(withoutFile))).toMatchObject({
        status: 409,
        body: { errorCode: 'TRANSCRIPT_NOT_YET_PERSISTED', error: MISSING_FILE, retryable: true },
      });
      await fixture.client.forkChat({ ...withoutFile, allowHandoffFork: true });
      const handedOff = await fixture.client.getMessages(withoutFileId);
      expect(userContents(handedOff.messages)).toEqual([PROMPT]);
      expect(assistantContents(handedOff.messages)).toEqual([`echo:${PROMPT}`, EXTERNAL]);
    }, {
      serverEnvironment: environment,
      resolveServerEnvironment: ({ home }) => {
        profileDirectory = join(home, PROFILE);
        return { CLAUDE_TEST_CONFIG_DIR: profileDirectory };
      },
      async prepareWorkspace(directories) {
        const fakeModule = fileURLToPath(
          new URL('../../support/fake-claude-cli.ts', import.meta.url),
        );
        const binaryPath = join(directories.root, 'claude');
        await writeFile(
          binaryPath,
          `#!${process.execPath}\nimport ${JSON.stringify(pathToFileURL(fakeModule).href)};\n`,
        );
        await chmod(binaryPath, 0o755);
        environment.CLAUDE_BINARY = binaryPath;
        environment.ANTHROPIC_API_KEY = 'integration-fake-claude-key';
      },
    });
  }, 120_000);
});
