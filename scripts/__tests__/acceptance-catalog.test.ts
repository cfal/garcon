import { expect, test } from 'bun:test';
import { resolve } from 'node:path';
import { scenarios, selectScenarios } from '../../integration-tests/acceptance/catalog.ts';

const root = resolve(import.meta.dir, '../..');
const ids = (...paths: string[]) => selectScenarios(paths).scenarios.map(({ id }) => id);

test('every journey has one test and product files that lead to it', () => {
  const tests = [...new Bun.Glob('integration-tests/tests/acceptance/*.test.ts').scanSync({ cwd: root })];
  expect(scenarios.map(({ id }) => `integration-tests/tests/acceptance/${id}.test.ts`).sort()).toEqual(tests.sort());
  const files = Bun.spawnSync(['git', 'ls-files', '-z', 'web/src', 'contract', 'crates'], { cwd: root });
  const reached = new Set(files.stdout.toString().split('\0').filter(Boolean).flatMap(path => ids(path)));
  expect([...reached].sort()).toEqual(scenarios.map(({ id }) => id).sort());
});

test.each([
  ['web/src/lib/components/chat/queue/QueueControls.svelte', ['queue-edit']],
  ['web/src/lib/components/chat/queue/QueuedInputTrayRow.svelte', ['queue-edit']],
  ['crates/garcon-execution/src/accepted_input_handler.rs', ['chat-send', 'queue-edit', 'steer-and-stop']],
  ['web/src/lib/components/chat/chat-action-controller.svelte.ts', ['chat-maintenance', 'fork-handoff']],
  ['web/src/lib/components/chat/shared-message-projection.ts', ['public-share']],
  ['crates/garcon-ledger/src/connection_setup.rs', ['chat-send']],
  ['web/src/lib/components/layout/AppShell.svelte', ['chat-switching', 'mobile-sidebar']],
  ['crates/garcon-http/src/ws/chat_reload.rs', ['chat-maintenance', 'reconnect']],
  ['web/src/lib/ws/connection.svelte.ts', ['reconnect']],
  ['crates/garcon-http/src/routes/files/tree.rs', ['files-edit']],
  ['contract/gh.ts', ['git-changes']],
  ['crates/garcon-http/src/routes/terminals.rs', ['terminal']],
  ['web/src/lib/components/settings/AppearanceSettingsSection.svelte', ['settings']],
  ['web/src/lib/components/settings/TranscriptSearchSettingsCard.svelte', ['search']],
  ['web/src/lib/components/settings/ScheduledPromptSwitch.svelte', ['schedules']],
  ['crates/garcon-stores/src/tickets/store.rs', ['tickets']],
  ['crates/garcon-link/src/rpc_protocol.rs', ['remote-executor']],
  ['web/src/routes/login/+page.svelte', ['sign-in']],
  ['crates/garcon-http/src/routes/api_providers.rs', ['new-chat-model']],
  ['crates/garcon-contract/src/script_result.rs', ['scripts']],
  ['crates/garcon-controller/src/chat_surface/agent_commands.rs', ['chat-switching', 'scripts']],
  ['web/src/lib/components/chat/transcript/rows/InterAgentMessageRow.svelte', ['scripts']],
  ['crates/garcon-stores/src/preambles/garcon-task.py', ['scripts', 'snippets']],
  ['integration-tests/tests/server/inter-agent-messaging.test.ts', ['scripts']],
  ['crates/garcon-execution/src/start_commands/delegated.rs', ['scripts']],
  ['contract/garcon-commands.ts', ['scripts']],
  ['contract/garcon-agent-result.ts', ['scripts']],
  ['contract/user-message-presentation.ts', ['scripts']],
  ['crates/garcon-monty-worker/src/lib.rs', ['scripts']],
  ['crates/garcon-eval-client/src/lib.rs', ['scripts']],
  ['crates/garcon-stores/src/preambles/garcon-workflow.py', ['snippets', 'workflows']],
  ['crates/garcon-chats/src/shares/redaction.rs', ['public-share']],
  ['web/src/lib/components/chat-map/ChatMap.svelte', ['chat-views']],
  ['web/src/lib/components/chat/transcript/AskUserQuestionForm.svelte', ['permissions']],
  ['crates/garcon-agent-claude/src/tool_use_converter.rs', ['tool-rendering', 'provider-claude']],
  ['crates/garcon-agent-pi/src/rpc_runtime/steering.rs', ['steer-and-stop', 'provider-pi']],
  ['crates/garcon-execution/src/fork_chat.rs', ['fork-handoff']],
  ['integration-tests/support/scripted-codex.ts', ['provider-codex']],
  ['integration-tests/acceptance/native-chat.ts', ['chat-maintenance', 'fork-handoff']],
  ['integration-tests/tests/acceptance/chat-views.test.ts', ['chat-views']],
  ['web/src/app.css', ['chat-send', 'chat-switching', 'mobile-sidebar']],
  ['web/messages/en.json', ['chat-send', 'chat-switching', 'mobile-sidebar']],
  ['crates/garcon-ledger/src/store.rs', ['chat-send']],
  ['integration-tests/acceptance/clip.ts', ['chat-send']],
  ['.github/workflows/integration-tests.yml', ['chat-send']],
])('journeys for %s', (path, expected) => expect(ids(path)).toEqual(expected));

test('journeys with the most changed files come first, up to six', () => {
  expect(ids()).toEqual(['chat-send']);
  expect(selectScenarios(['contract/ticket.ts', 'web/src/app.css', 'contract/terminal.ts', 'web/src/lib/terminal/a.ts'])).toEqual({
    scenarios: [
      { id: 'terminal', reason: '`contract/terminal.ts`, `web/src/lib/terminal/a.ts`' },
      { id: 'chat-send', reason: '`web/src/app.css`' },
      { id: 'tickets', reason: '`contract/ticket.ts`' },
      { id: 'chat-switching', reason: 'General coverage' },
      { id: 'mobile-sidebar', reason: 'General coverage' },
    ],
    gaps: [],
  });
  const all = scenarios.map(({ id }) => `integration-tests/tests/acceptance/${id}.test.ts`);
  expect(ids(...all)).toHaveLength(6);
  expect(selectScenarios(['web/src/a`\n## heading.ts']).scenarios[0]!.reason).toBe('`web/src/a ## heading.ts`');
  expect(selectScenarios(all).gaps.at(-1)).toContain('The limit of 6 clips leaves out');
});

test.each([
  ['web/src/lib/components/browser/BrowserSurface.svelte', 'browser'],
  ['crates/garcon-runtime/src/gh/gh_review_queries.rs', 'gh'],
  ['crates/garcon-runtime/src/git/worktrees.rs', 'worktree'],
  ['crates/garcon-agent-cursor/src/lib.rs', 'agent cursor'],
  ['web/src/lib/chat-canvas/canvas-content.ts', 'chat canvas'],
])('%s is reported as not shown', (path, area) => expect(selectScenarios([path]).gaps).toEqual([`No clip shows ${area}.`]));
