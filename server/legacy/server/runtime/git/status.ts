import { assertGitWorkingPath, isGitCancellation, markGitMutationDispatched } from './operation-context.js';
import { promises as fs } from 'fs';
import path from 'path';
import { GitDomainError } from './git-domain-error.js';
import { createLogger } from '../../common/log.js';
import { hasNodeErrorCode } from '../../common/errors.js';
import { chunkGitPathspecs, literalGitPathspec } from './pathspecs.js';
import { GIT_REF_RESULT_LIMITS, type GitCommandOptions } from './types.js';
import { DEFAULT_GIT_REF_SORT } from '../../../../../common/git-refs.js';
import { isExpectedMissingGitResult } from './comparison-errors.js';
import { commitSelectedFiles } from './selected-file-commit.js';
import { withRepositoryMutation } from './repository-coordination.js';
import { discard } from './discard.js';
import { pushBranchRef } from './push-branch.js';
import { parsePorcelainV1Z } from './porcelain-status.js';
import type {
  BranchOptions,
  CheckoutOptions,
  CommitIndexOptions,
  CommitMessageContextOptions,
  GitStatus,
  GitRemoteStatus,
  GitMutationResult,
  CommitOptions,
  FileOptions,
  GitCommitResult,
  GitRefOption,
  GitRefsResponse,
  GitRefsOptions,
  GitRefSort,
  ProjectOptions,
  PushOptions,
  RemoteInfo,
  RevertCommitOptions,
  StagePathsOptions,
} from './types.js';
import {
  assertGitRepository,
  readOnlyGitOptions,
  resolvePathWithinProject,
  runGit,
  runGitWithStdin,
} from './run.js';
import {
  assertExistingCommitRef,
  assertSafeBranchName,
  assertSafeRemoteName,
} from './ref-validation.js';

const logger = createLogger('git:status');
const COMMIT_MESSAGE_DIFF_CONTEXT_LINES = 10;
const LOCAL_BRANCH_REF_PATTERN = 'refs/heads';
const WHOLE_INDEX_COMMIT_STATE_REFS = ['MERGE_HEAD', 'CHERRY_PICK_HEAD', 'REVERT_HEAD'];
const NETWORK_GIT_DEFAULT_TIMEOUT_MS = 30_000;

function networkGitOptions(): GitCommandOptions {
  return {
    timeoutMs: NETWORK_GIT_DEFAULT_TIMEOUT_MS,
    // Fails fast on credential prompts instead of hanging until the timeout.
    env: { GIT_TERMINAL_PROMPT: '0' },
  };
}

type CommitMessageDiffRunner = (
  cwd: string,
  args: string[],
  options?: GitCommandOptions,
) => Promise<{ stdout: string }>;

function normalizeRefResultLimit(limit: number | undefined): number {
  if (!Number.isInteger(limit) || !limit || limit < 1) return GIT_REF_RESULT_LIMITS.default;
  return Math.min(limit, GIT_REF_RESULT_LIMITS.max);
}

async function hasCommitStateRef(projectPath: string, ref: string): Promise<boolean> {
  try {
    await runGit(
      projectPath,
      ['rev-parse', '--verify', '--quiet', ref],
      readOnlyGitOptions(),
    );
    return true;
  } catch (error) {
    if (isExpectedMissingGitResult(error)) return false;
    throw error;
  }
}

async function fileExists(filePath: string): Promise<boolean> {
  try {
    await fs.access(filePath);
    return true;
  } catch (error) {
    if (hasNodeErrorCode(error, 'ENOENT')) return false;
    throw error;
  }
}

async function hasRebaseOrAmConflictState(projectPath: string): Promise<boolean> {
  const { stdout } = await runGit(
    projectPath,
    [
      'rev-parse',
      '--git-path',
      'rebase-merge/stopped-sha',
      '--git-path',
      'rebase-merge/amend',
      '--git-path',
      'rebase-apply',
    ],
    readOnlyGitOptions(),
  );
  const [stoppedPath, amendPath, applyPath] = stdout
    .trimEnd()
    .split('\n')
    .map((statePath) => path.resolve(projectPath, statePath));

  if (await fileExists(applyPath)) return true;
  // Interactive edit stops permit isolated commits; conflicted stops omit the amend marker.
  return (await fileExists(stoppedPath)) && !(await fileExists(amendPath));
}

async function requiresWholeIndexCommit(projectPath: string): Promise<boolean> {
  // Git continuation states require preserving the complete staged operation.
  for (const ref of WHOLE_INDEX_COMMIT_STATE_REFS) {
    if (await hasCommitStateRef(projectPath, ref)) return true;
  }
  return hasRebaseOrAmConflictState(projectPath);
}

function normalizeRefSearchQuery(query: string | undefined): string | null {
  const trimmed = query?.trim() ?? '';
  if (!trimmed) return '';
  return /^[A-Za-z0-9._/@{}~^+-]+$/.test(trimmed) ? trimmed : null;
}

function refPatternsForQuery(query: string): string[] {
  // Keeps opening the selector cheap by avoiding large remote/tag namespaces until search.
  if (!query) return [LOCAL_BRANCH_REF_PATTERN];
  if (query.startsWith('refs/')) return [`${query}*`];
  if (query.includes('/')) {
    return [
      `refs/heads/${query}*`,
      `refs/remotes/${query}*`,
      `refs/tags/${query}*`,
    ];
  }
  return [
    `refs/heads/${query}*`,
    `refs/remotes/${query}*`,
    `refs/remotes/*/${query}*`,
    `refs/tags/${query}*`,
  ];
}

function gitRefDisplayName(refname: string): Pick<GitRefOption, 'name' | 'kind'> {
  if (refname.startsWith('refs/heads/')) {
    return { name: refname.slice('refs/heads/'.length), kind: 'local-branch' };
  }
  if (refname.startsWith('refs/remotes/')) {
    return { name: refname.slice('refs/remotes/'.length), kind: 'remote-branch' };
  }
  if (refname.startsWith('refs/tags/')) {
    return { name: refname.slice('refs/tags/'.length), kind: 'tag' };
  }
  return { name: refname, kind: 'other' };
}

function gitRefSortArgs(
  sort: GitRefSort,
  patterns: readonly string[],
): string[] {
  const canUseDefaultRefOrder =
    sort.key === 'name' &&
    sort.direction === 'asc' &&
    patterns.length === 1 &&
    patterns[0] === LOCAL_BRANCH_REF_PATTERN;
  // Git's full-refname order equals short-name order under this common prefix.
  // Omitting --sort lets --count stop iteration early.
  if (canUseDefaultRefOrder) return [];

  const directionPrefix = sort.direction === 'desc' ? '-' : '';
  const primary = sort.key === 'name' ? 'refname:lstrip=2' : 'creatordate';
  return ['--sort=refname', `--sort=${directionPrefix}${primary}`];
}

function creatorDateIso(value: string | undefined): string | null {
  if (!value || !/^-?\d+$/.test(value)) return null;
  const milliseconds = Number(value) * 1_000;
  if (!Number.isSafeInteger(milliseconds)) return null;
  const timestamp = new Date(milliseconds);
  return Number.isFinite(timestamp.getTime()) ? timestamp.toISOString() : null;
}

type AttachedBranch = { branch: string; ref: string };
type GitHeadIdentity = AttachedBranch | { branch: null; oid: string };

function parseGitRefLine(line: string, detachedOid: string | undefined): GitRefOption | null {
  if (!line) return null;
  const [refname, objectName, creatorDate, headMarker] = line.split('\0');
  if (!refname) return null;
  if (refname.startsWith('refs/remotes/') && refname.endsWith('/HEAD')) return null;

  const { name, kind } = gitRefDisplayName(refname);
  const isCurrent =
    kind === 'local-branch'
      ? headMarker === '*'
      : Boolean(detachedOid) && objectName === detachedOid;
  return {
    name,
    ref: refname,
    kind,
    updatedAt: creatorDateIso(creatorDate),
    ...(isCurrent ? { isCurrent: true } : {}),
  };
}

// Ref names can end in Unicode whitespace; only Git's line ending is formatting.
function stripGitLineEnding(stdout: string): string {
  return stdout.replace(/\r?\n$/, '');
}

async function readAttachedBranch(
  projectPath: string,
  signal?: AbortSignal,
): Promise<AttachedBranch | null> {
  try {
    // Revision lookup can select refs/HEAD instead of an unborn branch.
    const { stdout } = await runGit(projectPath, ['symbolic-ref', '--quiet', 'HEAD'], readOnlyGitOptions({ signal }));
    const ref = stripGitLineEnding(stdout);
    const prefix = 'refs/heads/';
    if (ref.startsWith(prefix)) return { branch: ref.slice(prefix.length), ref };
  } catch (error) {
    if (!isExpectedMissingGitResult(error)) throw error;
  }
  return null;
}

async function readHeadOid(projectPath: string, signal?: AbortSignal): Promise<string> {
  const { stdout } = await runGit(projectPath, ['show-ref', '--verify', '--hash', 'HEAD'], readOnlyGitOptions({ signal }));
  return stdout.trim();
}

async function readGitHeadIdentity(projectPath: string, signal?: AbortSignal): Promise<GitHeadIdentity> {
  const branch = await readAttachedBranch(projectPath, signal);
  return branch ?? { branch: null, oid: await readHeadOid(projectPath, signal) };
}

async function hasHeadCommit(projectPath: string): Promise<boolean> {
  try {
    await runGit(projectPath, ['show-ref', '--verify', '--quiet', 'HEAD'], readOnlyGitOptions());
    return true;
  } catch (error) {
    if (isExpectedMissingGitResult(error)) return false;
    throw error;
  }
}

async function verifyCheckedOutRef(projectPath: string, ref: string, ...fields: string[]): Promise<string[]> {
  const format = ['%(HEAD)', ...fields].join('%00');
  const { stdout } = await runGit(
    projectPath,
    ['for-each-ref', '--count=1', `--format=${format}`, ref],
    readOnlyGitOptions({ env: { LC_ALL: 'C' } }),
  );
  // Git checks existence and the original ref bytes, even if UTF-8 decoding lost the distinction.
  const [marker, ...values] = stripGitLineEnding(stdout).split('\0');
  if (marker !== '*') {
    throw new GitDomainError('INVALID_INPUT', 'The checked-out branch has no commits or its exact name could not be verified.');
  }
  return values;
}

async function statusWithoutUpstream(projectPath: string, branch: string): Promise<GitRemoteStatus> {
  const { stdout } = await runGit(projectPath, ['remote'], readOnlyGitOptions());
  const remotes = stdout.split(/\r?\n/).filter(Boolean);
  return {
    hasRemote: remotes.length > 0,
    hasUpstream: false,
    branch,
    remoteName: remotes.includes('origin') ? 'origin' : remotes[0] ?? null,
    message: 'No remote tracking branch configured',
  };
}

async function resolveLocalBranchCheckoutName(
  projectPath: string,
  ref: string,
  signal?: AbortSignal,
): Promise<string | null> {
  const branch = ref.startsWith('refs/heads/')
    ? ref.slice('refs/heads/'.length)
    : ref.startsWith('refs/')
      ? ''
      : ref;
  if (!branch) return null;

  try {
    await runGit(
      projectPath,
      ['rev-parse', '--verify', '--quiet', `refs/heads/${branch}`],
      readOnlyGitOptions({ signal }),
    );
    return branch;
  } catch {
    return null;
  }
}

async function resolveDetachedHeadLabel(projectPath: string, head: string, signal?: AbortSignal): Promise<string> {
  try {
    const { stdout } = await runGit(
      projectPath,
      [
        'for-each-ref',
        '--format=%(refname:short)',
        '--points-at',
        'HEAD',
        'refs/remotes',
        'refs/tags',
      ],
      readOnlyGitOptions({ signal }),
    );
    const label = stdout
      .split('\n')
      .map((line) => line.trim())
      .filter((line) => line && !line.endsWith('/HEAD'))[0];
    if (label) return label;
  } catch {
    // Unknown detached refs fall through to a short SHA.
  }

  try {
    const { stdout } = await runGit(
      projectPath,
      ['rev-parse', '--short', 'HEAD'],
      readOnlyGitOptions({ signal }),
    );
    return stdout.trim() || head.slice(0, 7) || 'HEAD';
  } catch {
    return head.slice(0, 7) || 'HEAD';
  }
}

export async function collectCommitMessageDiffContext(
  projectPath: string,
  files: string[],
  runGitFn: CommitMessageDiffRunner = runGit,
  signal?: AbortSignal,
): Promise<string> {
  let diffContext = '';
  for (const chunk of chunkGitPathspecs(files)) {
    try {
      const { stdout } = await runGitFn(projectPath, [
        'diff',
        '--cached',
        '--no-ext-diff',
        '--no-color',
        `-U${COMMIT_MESSAGE_DIFF_CONTEXT_LINES}`,
        '--',
        ...chunk,
        ], readOnlyGitOptions({ signal, maxStdoutBytes: 320_000, truncateStdout: true }));
      if (stdout) {
        diffContext = `${diffContext}${diffContext ? '\n' : ''}${stdout}`.slice(0, 80_000);
        if (diffContext.length === 80_000) break;
      }
      } catch (error) {
        if (signal?.aborted) throw error;
        logger.error('Failed to collect staged diff', { fileCount: chunk.length });
    }
  }
  return diffContext;
}

async function resolveStatusBranch(projectPath: string): Promise<{ branch: string; hasCommits: boolean }> {
  const [symbolic, oid] = await Promise.allSettled([readAttachedBranch(projectPath), readHeadOid(projectPath)]);
  if (symbolic.status === 'rejected') throw symbolic.reason;
  const branch = symbolic.value?.branch;
  if (oid.status === 'rejected') {
    if (branch === undefined || isGitCancellation(oid.reason)) throw oid.reason;
    // Only the quiet form of show-ref distinguishes an unborn HEAD from a lookup error.
    return { branch, hasCommits: await hasHeadCommit(projectPath) };
  }
  return { branch: branch ?? await resolveDetachedHeadLabel(projectPath, oid.value), hasCommits: true };
}

export function createStatusOperations() {
  async function getStatus({ projectPath }: ProjectOptions): Promise<GitStatus> {
    await assertGitRepository(projectPath);

    // Branch resolution and the working-tree scan are independent reads;
    // run them concurrently instead of paying sequential spawn latency.
    const [branchInfo, { stdout: statusOutput }] = await Promise.all([
      resolveStatusBranch(projectPath),
      runGit(projectPath, ['status', '--porcelain', '-z', '-uall'], readOnlyGitOptions()),
    ]);
    const { branch, hasCommits } = branchInfo;

    const modified: string[] = [];
    const added: string[] = [];
    const deleted: string[] = [];
    const untracked: string[] = [];
    parsePorcelainV1Z(statusOutput).forEach(({ path: file, indexStatus: staged, workTreeStatus: unstaged }) => {
      if (!file) return;
      // Classifies by letter so every porcelain variant lands somewhere:
      // T (typechange) and U (unmerged) count as modifications of a tracked
      // path, and any A wins because the index still holds an addition. Index
      // intent also wins over worktree deletion, so AD/MD read as added or
      // modified rather than deleted. Renames and copies remain omitted from
      // this projection; the workbench represents their two-path identity.
      if (staged === 'R' || staged === 'C' || unstaged === 'R' || unstaged === 'C') return;
      if (staged === 'A' || unstaged === 'A') {
        added.push(file);
      } else if (
        staged === 'U' || unstaged === 'U' ||
        staged === 'M' || unstaged === 'M' ||
        staged === 'T' || unstaged === 'T'
      ) {
        modified.push(file);
      } else if (staged === 'D' || unstaged === 'D') {
        deleted.push(file);
      } else if (staged === '?' && unstaged === '?') {
        untracked.push(file);
      }
    });

    return { branch, hasCommits, modified, added, deleted, untracked };
  }

  async function initialCommit({ projectPath }: ProjectOptions): Promise<GitMutationResult> {
    await assertGitRepository(projectPath);

    try {
      await runGit(projectPath, ['rev-parse', 'HEAD'], readOnlyGitOptions());
      throw new GitDomainError('INVALID_INPUT', 'Initial commit is only available for repositories with no existing commits.');
    } catch (e) {
      if (e instanceof GitDomainError) throw e;
      // Expected: rev-parse fails when there are no commits
    }

    await runGit(projectPath, ['add', '.']);
    const { stdout } = await runGit(projectPath, ['commit', '-m', 'Initial commit']);
    return { success: true, output: stdout, message: 'Initial commit created successfully' };
  }

  async function commit({ projectPath, message, files }: CommitOptions): Promise<GitCommitResult> {
    await assertGitRepository(projectPath);
    for (const file of files) {
      if (!file) throw new GitDomainError('INVALID_INPUT', 'Pathspecs cannot be empty.');
      if (file.includes('\0')) {
        throw new GitDomainError('INVALID_INPUT', 'Pathspecs cannot contain NUL bytes.');
      }
      try {
        resolvePathWithinProject(projectPath, file);
      } catch {
        throw new GitDomainError(
          'INVALID_INPUT',
          'Pathspecs must resolve inside the project root.',
        );
      }
    }
    return withRepositoryMutation(projectPath, async () => {
      if (!(await requiresWholeIndexCommit(projectPath))) {
        const result = await commitSelectedFiles(projectPath, message, files);
        return { success: true, ...result, commitScope: 'selected-files' };
      }

      for (const file of files) {
        await runGit(projectPath, ['add', '--', literalGitPathspec(file)]);
      }
      const { stdout } = await runGit(projectPath, ['commit', '-m', message]);
      return {
        success: true,
        output: stdout,
        commitScope: 'whole-index',
        indexSynchronized: true,
      };
    });
  }

  async function getRefs({
    projectPath,
    query,
    limit,
    sort = DEFAULT_GIT_REF_SORT,
    signal,
  }: GitRefsOptions): Promise<GitRefsResponse> {
    const normalizedQuery = normalizeRefSearchQuery(query);
    if (normalizedQuery === null) {
      await assertGitRepository(projectPath, signal);
      return { refs: [] };
    }

    const refPatterns = refPatternsForQuery(normalizedQuery);
    const refArgs = [
      'for-each-ref',
      `--count=${normalizeRefResultLimit(limit)}`,
      ...gitRefSortArgs(sort, refPatterns),
      '--format=%(refname)%00%(objectname)%00%(creatordate:unix)%00%(HEAD)',
      ...refPatterns,
    ];
    const [repositoryResult, identityResult, refResult] =
      await Promise.allSettled([
        assertGitRepository(projectPath, signal),
        readGitHeadIdentity(projectPath, signal),
        runGit(projectPath, refArgs, readOnlyGitOptions({ signal })),
      ]);

    // Preserves repository validation as the canonical failure; failures wait for every command to settle.
    if (repositoryResult.status === 'rejected') throw repositoryResult.reason;
    if (identityResult.status === 'rejected' && signal?.aborted) throw identityResult.reason;
    if (refResult.status === 'rejected') throw refResult.reason;

    const detachedOid = identityResult.status === 'fulfilled' && identityResult.value.branch === null
      ? identityResult.value.oid
      : undefined;
    const refs = refResult.value.stdout
      .split('\n')
      .map((line) => parseGitRefLine(line, detachedOid))
      .filter((ref): ref is GitRefOption => Boolean(ref));
    return { refs };
  }

  async function getBranches(options: ProjectOptions): Promise<{ branches: string[] }> {
    const { refs } = await getRefs(options);
    const branches = refs
      .filter((ref) => ref.kind === 'local-branch')
      .map((ref) => ref.name)
      .filter((branch, index, self) => self.indexOf(branch) === index);
    return { branches };
  }

  async function checkout({ projectPath, ref, refKind, signal }: CheckoutOptions): Promise<GitMutationResult> {
    await assertGitRepository(projectPath);
    await assertExistingCommitRef(projectPath, ref, 'checkout', signal);
    const localBranch = refKind === undefined || refKind === 'local-branch'
      ? await resolveLocalBranchCheckoutName(projectPath, ref, signal)
      : null;
    if (refKind === 'local-branch' && !localBranch) {
      throw new GitDomainError('INVALID_INPUT', 'Invalid local branch ref.');
    }
    const args = localBranch
      ? ['checkout', localBranch]
      : ['checkout', '--detach', ref];
    const { stdout } = await runGit(projectPath, args);
    return { success: true, output: stdout };
  }

  async function createBranch({ projectPath, branch, baseRef, signal }: BranchOptions): Promise<GitMutationResult> {
    await assertGitRepository(projectPath);
    await assertSafeBranchName(projectPath, branch, 'branch name', signal);
    if (baseRef) await assertExistingCommitRef(projectPath, baseRef, 'base', signal);
    const args = ['checkout', '-b', branch];
    if (baseRef) args.push(baseRef);
    const { stdout } = await runGit(projectPath, args);
    return { success: true, output: stdout };
  }

  async function collectCommitMessageContext({ projectPath, files, signal }: CommitMessageContextOptions) {
    const diff = await collectCommitMessageDiffContext(projectPath, files, runGit, signal);
    return { diff };
  }

  async function getRemoteStatus({ projectPath }: ProjectOptions): Promise<GitRemoteStatus> {
    await assertGitRepository(projectPath);

    const head = await readGitHeadIdentity(projectPath);
    if (head.branch === null) return statusWithoutUpstream(projectPath, 'HEAD');

    const [remoteName, remoteBranch, track] = await verifyCheckedOutRef(
      projectPath, head.ref, '%(upstream:remotename)', '%(upstream:short)', '%(upstream:track,nobracket)',
    );
    if (!remoteName || !remoteBranch || track === 'gone') {
      return statusWithoutUpstream(projectPath, head.branch);
    }

    const counts = /^(?:ahead (\d+))?(?:, )?(?:behind (\d+))?$/.exec(track);
    if (!counts) throw new Error('Git returned unrecognized upstream tracking counts.');
    const ahead = Number(counts[1] ?? 0);
    const behind = Number(counts[2] ?? 0);
    return {
      hasRemote: true, hasUpstream: true, branch: head.branch,
      remoteName, remoteBranch, ahead, behind, isUpToDate: ahead === 0 && behind === 0,
    };
  }

  async function fetch({ projectPath }: ProjectOptions): Promise<GitMutationResult> {
    await assertGitRepository(projectPath);

    const { stdout: fetchBranch } = await runGit(
      projectPath,
      ['rev-parse', '--abbrev-ref', 'HEAD'],
      readOnlyGitOptions(),
    );
    const branch = fetchBranch.trim();

    let remoteName = 'origin';
    try {
      const { stdout } = await runGit(
        projectPath,
        ['rev-parse', '--abbrev-ref', `${branch}@{upstream}`],
        readOnlyGitOptions(),
      );
      remoteName = stdout.trim().split('/')[0];
    } catch {
      logger.info('No upstream configured, using origin as fallback');
    }

    const { stdout } = await runGit(projectPath, ['fetch', remoteName], networkGitOptions());
    return { success: true, output: stdout || 'Fetch completed successfully', remoteName };
  }

  async function pull({ projectPath }: ProjectOptions): Promise<GitMutationResult> {
    await assertGitRepository(projectPath);

    const { stdout: pullBranch } = await runGit(
      projectPath,
      ['rev-parse', '--abbrev-ref', 'HEAD'],
      readOnlyGitOptions(),
    );
    const branch = pullBranch.trim();

    let remoteName = 'origin';
    let remoteBranch = branch;
    try {
      const { stdout } = await runGit(
        projectPath,
        ['rev-parse', '--abbrev-ref', `${branch}@{upstream}`],
        readOnlyGitOptions(),
      );
      const tracking = stdout.trim();
      remoteName = tracking.split('/')[0];
      remoteBranch = tracking.split('/').slice(1).join('/');
    } catch {
      logger.info('No upstream configured, using origin/branch as fallback');
    }

    const { stdout } = await runGit(
      projectPath,
      ['pull', remoteName, remoteBranch],
      networkGitOptions(),
    );
    return {
      success: true,
      output: stdout || 'Pull completed successfully',
      remoteName,
      remoteBranch,
    };
  }

  // Returns list of configured remotes with their fetch URLs.
  async function getRemotes({ projectPath }: ProjectOptions): Promise<{ remotes: RemoteInfo[] }> {
    await assertGitRepository(projectPath);

    const { stdout } = await runGit(projectPath, ['remote', '-v'], readOnlyGitOptions());
    const seen = new Map<string, RemoteInfo>();
    for (const line of stdout.trim().split('\n')) {
      if (!line.trim()) continue;
      const parts = line.split(/\s+/);
      if (parts.length >= 2 && !seen.has(parts[0])) {
        seen.set(parts[0], { name: parts[0], url: parts[1] });
      }
    }
    return { remotes: Array.from(seen.values()) };
  }

  async function push({ projectPath, remote, remoteBranch }: PushOptions): Promise<GitMutationResult> {
    await assertGitRepository(projectPath);

    const targetRemote = remote || 'origin';
    assertSafeRemoteName(targetRemote);
    const head = await readGitHeadIdentity(projectPath);
    if (head.branch === null) throw new GitDomainError('INVALID_INPUT', 'Check out a local branch before pushing.');
    if (remoteBranch !== undefined && remoteBranch !== head.branch) {
      throw new GitDomainError('INVALID_INPUT', 'Remote branch must match the current local branch.');
    }
    await verifyCheckedOutRef(projectPath, head.ref);

    await pushBranchRef(projectPath, targetRemote, head.ref, networkGitOptions());
    return {
      success: true,
      output: 'Push completed successfully',
      remoteName: targetRemote,
      remoteBranch: head.branch,
    };
  }

  async function deleteUntracked({ projectPath, file }: FileOptions): Promise<GitMutationResult> {
    await assertGitRepository(projectPath);
    const filePath = resolvePathWithinProject(projectPath, file);
    if (filePath === path.resolve(projectPath)) {
      throw new GitDomainError('INVALID_INPUT', 'The project directory cannot be deleted as an untracked file.');
    }

    const pathspec = literalGitPathspec(file);
    // Clean tracked descendants do not appear in porcelain status.
    const { stdout: indexedPaths } = await runGit(
      projectPath,
      ['ls-files', '-z', '--', pathspec],
      readOnlyGitOptions(),
    );
    if (indexedPaths.length > 0) {
      throw new GitDomainError('INVALID_INPUT', 'The path contains files tracked by Git. Use discard for tracked files.');
    }

    const { stdout: statusOutput } = await runGit(
      projectPath,
      ['status', '--porcelain', '--', pathspec],
      readOnlyGitOptions(),
    );
    if (!statusOutput.trim()) {
      throw new GitDomainError('INVALID_INPUT', 'The file is either tracked already or does not exist on disk.');
    }

    const status = statusOutput.substring(0, 2);
    if (status !== '??') {
      throw new GitDomainError('INVALID_INPUT', 'The file is tracked by Git. Use discard for tracked files.');
    }

    await assertGitWorkingPath(filePath);
    const stats = await fs.lstat(filePath);
    markGitMutationDispatched();
    if (stats.isDirectory()) {
      await fs.rm(filePath, { recursive: true, force: true });
      return { success: true, message: `Untracked directory ${file} deleted successfully` };
    }

    await fs.unlink(filePath);
    return { success: true, message: `Untracked file ${file} deleted successfully` };
  }

  async function commitIndex({ projectPath, message }: CommitIndexOptions): Promise<GitMutationResult> {
    await assertGitRepository(projectPath);
    return withRepositoryMutation(projectPath, async () => {
      const { stdout } = await runGit(projectPath, ['commit', '-m', message]);
      return { success: true, output: stdout };
    });
  }

  function pathspecStdin(paths: string[]): string {
    return paths.map((filePath) => `${literalGitPathspec(filePath)}\0`).join('');
  }

  async function stagePaths({ projectPath, paths, mode }: StagePathsOptions): Promise<GitMutationResult> {
    await assertGitRepository(projectPath);
    if (paths.length === 0) {
      throw new GitDomainError('INVALID_INPUT', 'At least one path is required.');
    }

    for (const filePath of paths) {
      if (filePath.length === 0) {
        throw new GitDomainError('INVALID_INPUT', 'Pathspecs cannot be empty.');
      }
      if (filePath.includes('\0')) {
        throw new GitDomainError('INVALID_INPUT', 'Pathspecs cannot contain NUL bytes.');
      }
      resolvePathWithinProject(projectPath, filePath);
    }

    const input = pathspecStdin(paths);
    if (mode === 'stage') {
      await runGitWithStdin(projectPath, ['add', '--pathspec-from-file=-', '--pathspec-file-nul'], input);
    } else {
      await runGitWithStdin(
        projectPath,
        ['reset', '-q', 'HEAD', '--pathspec-from-file=-', '--pathspec-file-nul'],
        input,
      );
    }
    return { success: true };
  }

  async function revertCommit({ projectPath, commit }: RevertCommitOptions): Promise<GitMutationResult> {
    await assertGitRepository(projectPath);
    await assertExistingCommitRef(projectPath, commit, 'commit');

    const { stdout: parentLine } = await runGit(
      projectPath,
      ['rev-list', '--parents', '-n', '1', commit],
      readOnlyGitOptions(),
    );
    const parentCount = parentLine.trim().split(/\s+/).filter(Boolean).length - 1;
    // Uses first parent for merge commits to match the commit screen default diff.
    const args = parentCount > 1
      ? ['revert', '--no-edit', '-m', '1', commit]
      : ['revert', '--no-edit', commit];
    const { stdout } = await runGit(projectPath, args);
    return { success: true, output: stdout || `Commit ${commit.slice(0, 7)} reverted` };
  }


  return {
    getStatus,
    initialCommit,
    commit,
    getBranches,
    getRefs,
    checkout,
    createBranch,
    collectCommitMessageContext,
    getRemoteStatus,
    getRemotes,
    fetch,
    pull,
    push,
    discard,
    deleteUntracked,
    commitIndex,
    stagePaths,
    revertCommit,
  };
}
