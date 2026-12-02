import { execFileSync } from 'node:child_process';
import { canonicalPath, layoutConflicts, layoutPaths, layoutRootPaths } from './layout-paths.ts';

const typescriptProtocol = 'server/remote/transport/rpc-protocol.ts';
const rustProtocol = 'rust/garcon-link/src/rpc_protocol.rs';
const gateFile = 'scripts/protocol-review-gate.ts';
export const sharedWireFiles = new Set([
  'common/agent-execution.ts', 'common/agent-integration.ts', 'common/agents.ts',
  'common/chat-types.ts', 'common/chat-message-coercion.ts', 'common/chat-plan.ts', 'common/tool-schedule.ts', 'common/tool-result-message.ts', 'common/executors.ts',
  'common/agent-settings.ts', 'common/attachments.ts', 'common/chat-modes.ts',
  'common/http-error.ts', 'common/transcript-seed.ts', 'common/server-runtime.ts',
  'common/api-providers.ts', 'common/git.ts', 'common/gh.ts', 'common/git-execution.ts',
  'common/git-request-validation.ts', 'common/file-contracts.ts', 'common/terminal.ts',
  'common/terminal-error.ts', 'common/async-user-questions.ts', 'common/executor-path.ts',
  'common/tickets.ts', 'common/project-resolution.ts', 'common/chat-command-contracts.ts',
  'common/command-output.ts', 'common/usage.ts', 'common/agent-auth.ts',
  'common/input-format.ts', 'common/slash-commands.ts', 'common/json.ts',
  'common/user-message-presentation.ts', 'common/transcript-notice-details.ts', 'common/chat-stop.ts',
]);

export const rustWireFiles = new Set([
  rustProtocol,
  ...[
    'bulk_connection', 'cli_protocol', 'file_protocol', 'git_protocol', 'history_pages',
    'link_handshake', 'message_session', 'rpc', 'rpc_connection', 'rpc_lane', 'rpc_routing',
    'session_socket', 'session_transport', 'terminal_protocol', 'websocket_link',
  ].map(module => `rust/garcon-link/src/${module}.rs`),
  ...[
    'agent_auth', 'agent_execution', 'agent_integration', 'agent_settings', 'agents', 'api_providers',
    'async_user_questions', 'attachments', 'chat_command_contracts', 'chat_message_coercion',
    'chat_modes', 'chat_plan', 'chat_stop', 'chat_types', 'command_output', 'executor_path',
    'executors', 'file_contracts', 'gh', 'git', 'git_execution', 'git_request_validation',
    'http_error', 'input_format', 'json', 'project_resolution', 'server_runtime', 'slash_commands',
    'terminal', 'terminal_error', 'tickets', 'tool_result_message', 'tool_schedule',
    'transcript_notice_details', 'transcript_seed', 'usage', 'user_message_presentation',
  ].map(module => `rust/garcon-contract/src/${module}.rs`),
  ...[
    'cli_updates', 'errors', 'execution', 'execution_runtime', 'execution_v5', 'files', 'git',
    'host', 'integration', 'native_fork', 'native_history', 'producer', 'resources', 'services',
    'terminals', 'transcript', 'usage_history',
  ].map(module => `rust/garcon-interface/src/${module}.rs`),
]);

// Published commits that touched a wire source without a trailer, each reviewed
// afterwards. The branch's history is shared and is not rewritten, so the
// declaration a trailer would have carried is recorded here against the commit.
export const reviewedAfterPublication: Readonly<Record<string, string>> = {
  '2c0ea56f5e6c6487871fd3e86cdc63a79be7a12f':
    'Adds one unit test to rust/garcon-contract/src/git.rs; no wire type, method or encoding changes.',
  '82cb9bb90e143bfd5bd12314dec41865fb93bfd8':
    'Adds a test module to rust/garcon-contract/src/user_message_presentation.rs; no wire type or encoding changes.',
  'a4402f5fa73c10ec3655c65536f48a9a6ceb1de3':
    'Drops mut from one guard binding in rust/garcon-link/src/rpc.rs; no wire type, method or encoding changes.',
};

export function recordedDeclaration(commit: string): string {
  const reason = reviewedAfterPublication[commit];
  return reason ? `Protocol-Unchanged: ${reason}` : '';
}

export function requiresProtocolReview(path: string, rust = true): boolean {
  const file = canonicalPath(path);
  return sharedWireFiles.has(file)
    || file === 'server-agents/interface/src/errors.ts'
    || /^server-agents\/interface\/src\/contracts\/.*\.ts$/.test(file)
    || /^server\/remote\/transport\/(?:.*-protocol|rpc|rpc-routing|rpc-lane|link-handshake|websocket-link|message-session|session-socket)\.ts$/.test(file)
    || (rust && (rustWireFiles.has(file)
      || /^rust\/garcon-contract\/src\/(?:chat_command_contracts|chat_types|transcript_seed)\/.*\.rs$/.test(file)));
}

export interface TreeChange { path: string; before: string | null; after: string | null }

/** Reads `git diff-tree -r -z --no-renames` raw output; a zero object name is an absent side. */
export function parseTreeChanges(raw: string): TreeChange[] {
  const fields = raw.split('\0');
  const changes: TreeChange[] = [];
  for (let index = 0; index + 1 < fields.length; index += 2) {
    const [, , before, after] = fields[index]!.split(' ');
    const blob = (name: string | undefined) => !name || /^0+$/.test(name) ? null : name;
    changes.push({ path: fields[index + 1]!, before: blob(before), after: blob(after) });
  }
  return changes;
}

/**
 * The paths of every file whose content a commit changed. Changes are grouped by
 * the file's path before the layout move. A group is unchanged only when it is
 * one path whose content stayed the same, or a move: one path deleted and
 * another added with the deleted content. Anything else is a change at every
 * path in the group.
 */
export function changedFiles(changes: readonly TreeChange[]): string[] {
  const groups = new Map<string, TreeChange[]>();
  for (const change of changes) {
    const identity = canonicalPath(change.path);
    groups.set(identity, [...groups.get(identity) ?? [], change]);
  }
  return [...groups.values()].filter(group => !unchanged(group)).flat().map(change => change.path);
}

function unchanged(group: readonly TreeChange[]): boolean {
  if (group.length === 1) return group[0]!.before === group[0]!.after;
  if (group.length !== 2 || group[0]!.path === group[1]!.path) return false;
  const deleted = group.find(change => change.before && !change.after);
  const added = group.find(change => !change.before && change.after);
  return Boolean(deleted && added && deleted.before === added.after);
}

/** Fails a tree that holds a moved tree at both layouts. */
export function layoutProblem(commit: string, present: readonly string[]): string | null {
  const conflicts = layoutConflicts(present);
  return conflicts.length ? `${commit}: a moved tree exists at both layouts: ${conflicts.join('; ')}` : null;
}

export function protocolRevision(source: string): number {
  const match = source.match(/^(?:export const EXECUTOR_PROTOCOL_REVISION|pub const EXECUTOR_PROTOCOL_REVISION: u32) = (\d+);/m);
  if (!match) throw new Error('Cannot read EXECUTOR_PROTOCOL_REVISION');
  return Number(match[1]);
}

export function protocolReviewProblem(input: {
  files: readonly string[]; before: number; after: number; message: string; rust?: boolean;
}): string | null {
  if (input.after < input.before) return 'Executor protocol revision must not decrease';
  const files = input.files.filter(file => requiresProtocolReview(file, input.rust));
  if (!files.length || input.after > input.before) return null;
  if (/^Protocol-Unchanged: \S.{9,}$/m.test(input.message)) return null;
  return `Wire-defining files changed without a protocol bump or a Protocol-Unchanged: <reason> commit trailer:\n${files.join('\n')}`;
}

if (import.meta.main) {
  const base = process.argv[2];
  const head = process.argv[3] ?? 'HEAD';
  if (!base) throw new Error('Usage: bun scripts/protocol-review-gate.ts <base> [head]');
  // A wide tree change, such as the layout move itself, overflows the default output buffer.
  const git = (...args: string[]) => execFileSync('git', args, { encoding: 'utf8', maxBuffer: 1 << 30 }).trim();
  const commonBase = git('merge-base', base, head);
  // Each wire-changing commit must explain itself; a trailer on unrelated work is insufficient.
  const commits = git('rev-list', '--reverse', '--no-merges', '--parents', `${commonBase}..${head}`).split('\n').filter(Boolean)
    .map((line) => {
      const [commit, parent] = line.split(' ');
      return { commit: commit!, parent: parent! };
    });
  const messages = new Map(git('log', '-z', '--no-merges', '--format=%H%n%B', `${commonBase}..${head}`).split('\0')
    .filter(Boolean).map((entry) => {
      const split = entry.indexOf('\n');
      return [entry.slice(0, split), entry.slice(split + 1).trim()] as const;
    }));
  // One listing per commit names its layout roots and its protocol sources, by blob.
  const watched = [...layoutRootPaths, ...layoutPaths(rustProtocol), ...layoutPaths(typescriptProtocol)];
  const listings = new Map<string, Map<string, string>>();
  const listing = (commit: string) => {
    let entries = listings.get(commit);
    if (!entries) {
      entries = new Map(git('ls-tree', '-z', commit, '--', ...watched).split('\0').filter(Boolean).map((entry) => {
        const [meta, path] = entry.split('\t');
        return [path!, meta!.split(' ')[2]!] as const;
      }));
      listings.set(commit, entries);
      // A deeper path in the listing lists a root's children in place of the root itself.
      const paths = [...entries.keys()];
      const problem = layoutProblem(commit, layoutRootPaths.filter(root => paths.some(path => path === root || path.startsWith(`${root}/`))));
      if (problem) throw new Error(problem);
    }
    return entries;
  };
  // The listing has refused a tree holding both layouts, so a file has at most one blob.
  const blobAt = (commit: string, file: string) => {
    const entries = listing(commit);
    return layoutPaths(file).map(path => entries.get(path)).find(Boolean);
  };
  const revisions = new Map<string, number>();
  const blobRevision = (blob: string) => {
    let value = revisions.get(blob);
    if (value === undefined) revisions.set(blob, value = protocolRevision(git('cat-file', 'blob', blob)));
    return value;
  };
  const revision = (commit: string, rust: boolean) => {
    const file = rust ? rustProtocol : typescriptProtocol;
    const blob = blobAt(commit, file);
    if (!blob) throw new Error(`${commit}: ${file} is missing at every layout path`);
    const value = blobRevision(blob);
    const original = rust ? blobAt(commit, typescriptProtocol) : undefined;
    if (original && blobRevision(original) !== value) {
      throw new Error(`${commit}: Rust protocol revision ${value} differs from TypeScript revision ${blobRevision(original)}`);
    }
    return value;
  };
  for (const commit of [commonBase, head]) listing(commit);
  // The port's existing history predates Rust wire review; new commits opt in
  // through the gate in their own history, not the checked-out PR head.
  const rustReview = 'export const rustWireFiles =';
  const activation = git('log', '--reverse', '--format=%H', '--no-merges', '-S', rustReview, head, '--', gateFile).split('\n')[0];
  const rustReviewDescendants = new Set(activation ? git('rev-list', '--ancestry-path', `${activation}..${head}`).split('\n') : []);
  for (const { commit, parent } of commits) {
    const rust = commit === activation || rustReviewDescendants.has(commit);
    const problem = protocolReviewProblem({
      files: changedFiles(parseTreeChanges(git('diff-tree', '--no-commit-id', '-r', '-z', '--no-renames', commit))),
      before: revision(parent, rust),
      after: revision(commit, rust),
      // A recorded declaration stands in for the missing trailer only; the
      // other checks, such as a decreasing revision, still apply to the commit.
      message: [messages.get(commit)!, recordedDeclaration(commit)].join('\n'),
      rust,
    });
    if (problem) throw new Error(`${commit}: ${problem}`);
  }
  console.log(`Protocol review checked ${commits.length} commit(s).`);
}
