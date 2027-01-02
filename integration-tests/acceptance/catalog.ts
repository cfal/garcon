import type { ExecutionBackend } from '../support/execution-backend.js';

export interface AcceptanceScenario {
  readonly id: string;
  readonly title: string;
  readonly expectation: string;
  readonly areas: readonly string[];
  readonly viewport?: { readonly width: number; readonly height: number };
  readonly backend?: ExecutionBackend;
}

export interface ScenarioSelection {
  scenarios: { id: string; reason: string }[];
  gaps: string[];
}

export const scenarios: readonly AcceptanceScenario[] = [
  {
    id: 'chat-send',
    title: 'Send a chat message',
    expectation: 'Send by button, then press Enter for the next message. Each gets one reply.',
    areas: ['accepted-input'],
  },
  {
    id: 'queue-edit',
    title: 'Edit the message queue',
    expectation: 'Edit one queued message and remove another. Only the edited message should be delivered.',
    areas: ['queue', 'queued', 'accepted-input'],
  },
  {
    id: 'steer-and-stop',
    title: 'Steer and stop a running turn',
    expectation: 'Steer the active turn. Stop should return the chat to idle and keep both messages.',
    areas: ['steer', 'steering', 'stop', 'accepted-input', 'composer-status-bar'],
  },
  {
    id: 'chat-switching',
    title: 'Switch between chats',
    expectation: 'Rapid A/B/A switching keeps each chat draft and leaves the composer and the dock in place.',
    areas: ['(?:lib|components)/workspace', 'workspace-layout', 'app-shell', 'layout', 'chat-surface', 'draft', 'navigation', 'sidebar'],
  },
  {
    id: 'chat-maintenance',
    title: 'Reload and archive a chat',
    expectation: 'Recover the conversation from native history and reopen it in Archived.',
    areas: ['archive', 'archived', 'reload', 'chat-action', 'chat-order', 'native-chat'],
  },
  {
    id: 'reconnect',
    title: 'Reconnect and reload',
    expectation: 'Recover a reply missed during connection loss. Reload should show each message once.',
    areas: ['ws', 'browser-hub', 'reconnect', 'foreground-recovery', 'reauthentication'],
  },
  {
    id: 'mobile-sidebar',
    title: 'Phone viewport',
    expectation: 'Scroll to the last chat in the drawer and open it.',
    areas: ['mobile', 'app-shell', 'layout', 'sidebar'],
    viewport: { width: 390, height: 844 },
  },
  {
    id: 'files-edit',
    title: 'Edit a text file',
    expectation: 'Save an edit. Opening invalid UTF-8 must show an error and preserve the original bytes.',
    areas: ['files', 'folders', 'file-(?:tree|links|contracts)', 'highlighting'],
  },
  {
    id: 'git-changes',
    title: 'Rename and commit',
    expectation: 'Unstage both sides of a rename, stage them again and commit the new name.',
    areas: ['git', 'gh', 'pr', 'pull-request', 'worktree'],
  },
  {
    id: 'terminal',
    title: 'Keep terminal output',
    expectation: 'Run a command and reload. The same terminal should retain its output.',
    areas: ['terminal'],
  },
  {
    id: 'settings',
    title: 'Remember a preference',
    expectation: 'Enable transcript search and Shift+Enter to send. Both should survive a reload.',
    areas: ['settings', 'theme', 'usage', 'notification', 'telegram'],
  },
  {
    id: 'tickets',
    title: 'Create a ticket',
    expectation: 'Save a title and description, then reopen the ticket after reloading.',
    areas: ['ticket'],
  },
  {
    id: 'search',
    title: 'Find a conversation',
    expectation: 'Search for observatory and jump to the older matching message.',
    areas: ['search'],
  },
  {
    id: 'remote-executor',
    title: 'Recover a remote edit',
    expectation: 'Keep an offline edit and save it on the reconnected worker only.',
    areas: ['executor', 'garcon-link', 'remote-client', 'runtime-router', 'projects', 'project-path'],
    backend: 'remote-controller-dials',
  },
  {
    id: 'sign-in',
    title: 'Sign in to the workspace',
    expectation: 'Submit the isolated account and open its saved conversation.',
    areas: ['auth', 'login', 'routes/setup', 'onboarding'],
  },
  {
    id: 'new-chat-model',
    title: 'Choose a model',
    expectation: 'Choose Release Writer instead of the default model and verify that it answers.',
    areas: ['new-chat', 'model', 'provider', 'agents', 'generation', 'agent-auth', 'agent-direct'],
  },
  {
    id: 'scripts',
    title: 'Let an agent work with helpers',
    expectation: 'A helper reports while the agent is busy. Its report should appear once, under its name, after the agent answers.',
    areas: [
      'script', 'agent-command', 'inter-agent', 'garcon-task', 'garcon-command', 'garcon-agent-result',
      'user-message-presentation', 'delegated', 'delegation', 'monty-worker', 'eval-(?:client|protocol)',
    ],
  },
  {
    id: 'snippets',
    title: 'Use text and script snippets',
    expectation: 'Enable the workflow script for new chats, then expand and send a text snippet by alias.',
    areas: ['snippet', 'preamble', 'prompt-editor', 'refine'],
  },
  {
    id: 'workflows',
    title: 'Run a workflow',
    expectation: 'Start a workflow and see the completed step and its answer.',
    areas: ['workflow', 'sidebar-run'],
  },
  {
    id: 'schedules',
    title: 'Run a scheduled prompt',
    expectation: 'When the weekly report is due, its prompt and reply should appear in the chat.',
    areas: ['schedule', 'scheduled', 'scheduler', 'scheduling'],
  },
  {
    id: 'public-share',
    title: 'Review a public chat',
    expectation: 'Open the shared chat without signing in. Private answers and drafts should stay out.',
    areas: ['share', 'shared-chat', 'shared-message', 'routes/shared'],
  },
  {
    id: 'chat-views',
    title: 'Organize chats',
    expectation: 'Open the release plan from the Review column of the chat board.',
    areas: ['chat-board', 'chat-canvas', 'chat-map'],
  },
  {
    id: 'permissions',
    title: 'Decide a request',
    expectation: 'Allow a draft, deny publication and choose Review. Only the draft should exist.',
    areas: ['permission', 'approval', 'question'],
  },
  {
    id: 'tool-rendering',
    title: 'Review tool activity',
    expectation: 'Follow a command, a read and an edit. Verify the final file content.',
    areas: ['tool', 'converter', 'garcon-agents-(?:acp|common)', 'garcon-agent-(?:amp|antigravity|cursor|factory|fx|shell)'],
  },
  {
    id: 'fork-handoff',
    title: 'Fork a conversation',
    expectation: 'Continue with the same history in a fork and leave the original chat unchanged.',
    areas: ['fork', 'forking', 'handoff', 'chat-action', 'native-chat'],
  },
  ...(['claude', 'codex', 'pi', 'opencode'] as const).map(agent => {
    const name = { claude: 'Claude', codex: 'Codex', pi: 'Pi', opencode: 'OpenCode' }[agent];
    return {
      id: `provider-${agent}`,
      title: `Continue with ${name}`,
      expectation: `Send a follow-up through the pinned ${name} CLI and verify its answer.`,
      areas: [`(?:garcon-agent|scripted)-${agent}`, '(?<=integration-tests/)acceptance/provider'],
    };
  }),
];

const baseline = 'chat-send';
const sharedWeb = ['chat-switching', 'mobile-sidebar'];
const clipLimit = 6;
const journeys = scenarios.map(({ id, areas }) => ({ id, pattern: areaPattern('(?:^|[/-])', [id, ...areas]) }));
const unrecorded = areaPattern('/', [
  'browser(?!-)', 'rich-text', 'chat-clear', 'chat-export', 'gh', 'pull-request', 'worktree', 'usage', 'notification',
  'telegram', 'onboarding', 'chat-canvas', 'chat-map', 'garcon-agents-acp',
  'garcon-agent-(?:amp|antigravity|cursor|factory|fx|shell)',
]);

function areaPattern(start: string, areas: readonly string[]): RegExp {
  return new RegExp(`${start}(${areas.join('|')})(?:e?s)?(?=[/-]|$)`);
}

function kebabPath(path: string): string {
  return path.replace(/\.[^/]*$/, '').replace(/([a-z0-9])([A-Z])/g, '$1-$2').replace(/[_.]/g, '-').toLowerCase();
}

function describe(paths: readonly string[]): string {
  if (!paths.length) return 'General coverage';
  const shown = paths.slice(0, 3).map(path => `\`${path.replace(/[`\s]+/g, ' ')}\``).join(', ');
  return paths.length > 3 ? `${shown} and ${paths.length - 3} more` : shown;
}

export function selectScenarios(paths: readonly string[]): ScenarioSelection {
  const selected = new Map<string, string[]>();
  const missing = new Set<string>();
  const select = (id: string, ...files: string[]) => selected.set(id, [...selected.get(id) ?? [], ...files]);
  for (const path of paths) {
    const name = /^(?:web\/src|contract|crates|integration-tests)\//.test(path) ? kebabPath(path) : '';
    const owners = journeys.filter(({ pattern }) => pattern.test(name)).map(({ id }) => id);
    for (const id of owners.length > 1 ? owners.filter(id => id !== 'settings') : owners) select(id, path);
    const area = unrecorded.exec(name)?.[1];
    if (area) missing.add(area.replace('garcon-', '').replaceAll('-', ' '));
    if (owners.length) continue;
    select(baseline, path);
    if (path.startsWith('web/')) for (const id of sharedWeb) select(id);
  }
  if (!selected.size) select(baseline);
  const ranked = scenarios.flatMap(({ id }) => selected.has(id) ? [{ id, files: selected.get(id)! }] : [])
    .sort((left, right) => right.files.length - left.files.length);
  const omitted = ranked.splice(clipLimit);
  return {
    scenarios: ranked.map(({ id, files }) => ({ id, reason: describe(files) })),
    gaps: [
      ...missing.size ? [`No clip shows ${[...missing].join(', ')}.`] : [],
      ...omitted.length ? [`The limit of ${clipLimit} clips leaves out ${omitted.map(({ id }) => id).join(', ')}.`] : [],
    ],
  };
}
