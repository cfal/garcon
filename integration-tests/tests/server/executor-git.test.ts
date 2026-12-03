import { expect, test } from 'bun:test';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type { ExecutionGitResults, GitReviewDocumentRef } from '../../../contract/git-execution.js';
import { GIT_MAX_RESULT_BYTES } from '../../../contract/git-execution.js';
import type { GitStashEntry } from '../../../contract/git.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { initializeFixtureRepository, runFixtureGit, runFixtureGitAt } from '../../support/git-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';

for (const executionBackend of ['in-process', 'remote-controller-dials', 'remote-executor-dials'] as const) {
  test(`Git Push publishes the confirmed branch, not its same-named tag (${executionBackend})`, async () => {
    await withIntegrationFixture(`git-push-ref-${executionBackend}`, async fixture => {
      const { client } = fixture;
      const project = fixture.executionDirs.project;
      const target = { executorId: client.executorId, project };
      const query = new URLSearchParams(target);
      const push = (remoteBranch?: string) => client.post('/api/v1/git/push', { ...target, remote: 'origin', remoteBranch });
      const remote = join(fixture.executionDirs.root, 'origin.git');
      const refs = () => runFixtureGit(remote, 'for-each-ref', '--sort=refname', '--format=%(refname) %(objectname)');
      const head = async () => (await runFixtureGit(project, 'rev-parse', 'HEAD')).trim();

      await initializeFixtureRepository(project);
      await runFixtureGit(project, 'config', 'core.warnAmbiguousRefs', 'true');
      await runFixtureGit(project, 'branch', '-m', 'release');
      await runFixtureGit(project, 'tag', 'release');
      const tag = await head();
      await runFixtureGit(project, 'commit', '--allow-empty', '-m', 'Advance branch only');
      await runFixtureGit(project, 'init', '--bare', remote);
      await runFixtureGit(project, 'remote', 'add', 'origin', remote);

      expect(await client.get(`/api/v1/git/worktrees?${query}`)).toMatchObject({ worktrees: [{ branch: 'release' }] });
      expect(await client.get(`/api/v1/git/status?${query}`)).toMatchObject({ branch: 'release', hasCommits: true });
      expect(await client.get(`/api/v1/git/remote-status?${query}`)).toMatchObject({ branch: 'release', hasUpstream: false });
      for (const invalid of [{ remoteBranch: null }, { remote: 42 }]) {
        expect(await rejectionOf(client.post('/api/v1/git/push', { ...target, ...invalid })))
          .toMatchObject({ status: 400, body: { errorCode: 'GIT_INVALID_INPUT' } });
        expect(await refs()).toBe('');
      }
      expect(await push()).toMatchObject({ success: true, remoteBranch: 'release' });
      expect(await refs()).toBe(`refs/heads/release ${await head()}\n`);

      await runFixtureGit(project, 'push', 'origin', 'refs/tags/release');
      await runFixtureGit(project, 'branch', '--set-upstream-to=origin/release');
      await runFixtureGit(project, 'commit', '--allow-empty', '-m', 'Advance tracked branch');
      expect(await client.get(`/api/v1/git/remote-status?${query}`)).toMatchObject({ branch: 'release', hasUpstream: true, ahead: 1 });
      expect(await push('release')).toMatchObject({ success: true, remoteBranch: 'release' });
      const published = `refs/heads/release ${await head()}\nrefs/tags/release ${tag}\n`;
      expect(await refs()).toBe(published);

      await runFixtureGit(project, 'switch', '-c', 'heads/release');
      await runFixtureGit(project, 'commit', '--allow-empty', '-m', 'Advance different branch');
      expect(await rejectionOf(push('release'))).toMatchObject({ status: 400, body: { errorCode: 'GIT_INVALID_INPUT' } });
      expect(await refs()).toBe(published);
      expect(await push('heads/release')).toMatchObject({ success: true, remoteBranch: 'heads/release' });
      expect(await refs()).toBe(`refs/heads/heads/release ${await head()}\n${published}`);

      await runFixtureGit(project, 'push', 'origin', 'HEAD:refs/heads/release');
      await runFixtureGit(project, 'switch', 'release');
      const advanced = await refs();
      const unconfirmed = 'Git did not confirm the push. Inspect the remote before pushing again.';
      expect(await rejectionOf(push('release'))).toMatchObject({
        status: 503, body: { errorCode: 'GIT_MUTATION_OUTCOME_UNKNOWN', error: unconfirmed + '\n[rejected] (non-fast-forward)' },
      });
      expect(await refs()).toBe(advanced);

      await runFixtureGit(project, 'switch', '-c', 'candidate');
      await runFixtureGit(project, 'push', 'origin', 'HEAD:refs/heads/refs/heads/candidate');
      const aliased = await refs();
      expect(await rejectionOf(push('candidate'))).toMatchObject({
        status: 503, body: { errorCode: 'GIT_MUTATION_OUTCOME_UNKNOWN', error: unconfirmed },
      });
      expect(await refs()).toBe(aliased);
    }, { executionBackend, projectRoots: 'separate' });
  }, 60_000);

  test(`Git quick summary reports untracked presence without weakening full review (${executionBackend})`, async () => {
    await withIntegrationFixture(`git-quick-summary-${executionBackend}`, async fixture => {
      const { client } = fixture;
      const project = fixture.executionDirs.project;
      const target = { executorId: client.executorId, project };
      await initializeFixtureRepository(project);
      if (client.executorId !== 'local') await initializeFixtureRepository(fixture.dirs.project);
      const summary = () => client.post<ExecutionGitResults['getQuickSummary']>('/api/v1/git/quick-summary', target);
      expect(await summary()).toMatchObject({
        ...target, status: 'ready', branch: 'main', hasChanges: false, hasUntracked: false,
        diffStats: { additions: 0, deletions: 0 }, instanceId: expect.any(String),
      });
      await mkdir(join(project, 'artifacts/nested'), { recursive: true });
      const files = Array.from({ length: 32 }, (_, i) => `artifacts/nested/${i}.txt`);
      for (const file of files) await writeFile(join(project, file), 'new\n');
      const untracked = await summary();
      expect(untracked).toMatchObject({
        ...target, status: 'ready', hasChanges: true, hasUntracked: true,
        diffStats: { additions: 0, deletions: 0 },
      });
      expect(untracked).not.toHaveProperty('untrackedFiles');
      expect(untracked).not.toHaveProperty('fingerprint');
      const snapshot = await client.post<ExecutionGitResults['getWorkbenchSnapshot']>(
        '/api/v1/git/workbench/snapshot', { ...target, mode: 'working', context: 3 },
      );
      if (snapshot.status !== 'ready') throw new Error('Expected full review');
      expect(snapshot.reviewSummary.files.map(file => file.path).sort()).toEqual(files.sort());
      const fingerprint = await client.post<ExecutionGitResults['getWorkingTreeFingerprint']>(
        '/api/v1/git/working-tree/fingerprint', target,
      );
      expect(fingerprint).toMatchObject({ status: 'ready', fingerprintVersion: 1, changedPathCount: 32 });
      await runFixtureGit(project, 'add', '--', 'artifacts');
      expect(await summary()).toMatchObject({
        status: 'ready', hasChanges: true, hasUntracked: false, diffStats: { additions: 32, deletions: 0 },
      });
      await runFixtureGit(project, 'commit', '-m', 'Track artifacts');
      expect(await summary()).toMatchObject({ status: 'ready', hasChanges: false, hasUntracked: false });
      if (client.executorId !== 'local') {
        expect(await runFixtureGit(fixture.dirs.project, 'rev-list', '--count', 'HEAD')).toBe('1\n');
      }
    }, { executionBackend, projectRoots: 'separate' });
  }, 60_000);

  test(`Git destructive selections stay literal and preserve tracked descendants (${executionBackend})`, async () => {
    await withIntegrationFixture(`git-literal-${executionBackend}`, async fixture => {
      const { client } = fixture;
      const project = fixture.executionDirs.project;
      const target = { executorId: client.executorId, project };
      await initializeFixtureRepository(project);
      await mkdir(join(project, 'dir'));
      await writeFile(join(project, 'dir/kept.txt'), 'tracked\n');
      await writeFile(join(project, '*.txt'), 'base\n');
      await runFixtureGit(project, 'add', '--', 'dir', ':(literal)*.txt');
      await runFixtureGit(project, 'commit', '-m', 'Track literal and descendant');
      await writeFile(join(project, 'other.txt'), 'base\n');
      await runFixtureGit(project, 'add', '--', 'other.txt');
      await runFixtureGit(project, 'commit', '-m', 'Unrelated sibling');
      await writeFile(join(project, 'dir/new.txt'), 'untracked\n');
      await writeFile(join(project, 'new.txt'), 'untracked sibling\n');
      for (const file of ['dir', '*.txt']) {
        expect(await rejectionOf(client.post('/api/v1/git/delete-untracked', { ...target, file })))
          .toMatchObject({ status: 400 });
      }
      expect(await readFile(join(project, 'dir/kept.txt'), 'utf8')).toBe('tracked\n');
      expect(await readFile(join(project, 'dir/new.txt'), 'utf8')).toBe('untracked\n');
      expect(await readFile(join(project, '*.txt'), 'utf8')).toBe('base\n');
      expect(await readFile(join(project, 'new.txt'), 'utf8')).toBe('untracked sibling\n');
      const query = new URLSearchParams({ ...target, file: '*.txt' });
      expect(await client.get(`/api/v1/git/file-history?${query}`))
        .toMatchObject({ commits: [{ subject: 'Track literal and descendant' }] });
      await client.post('/api/v1/git/delete-untracked', { ...target, file: 'dir/new.txt' });
      expect(await readFile(join(project, 'dir/kept.txt'), 'utf8')).toBe('tracked\n');

      await runFixtureGit(project, 'checkout', '-b', 'side');
      for (const file of ['*.txt', 'other.txt']) await writeFile(join(project, file), 'theirs\n');
      await runFixtureGit(project, 'commit', '-am', 'Side edits');
      await runFixtureGit(project, 'checkout', 'main');
      for (const file of ['*.txt', 'other.txt']) await writeFile(join(project, file), 'ours\n');
      await runFixtureGit(project, 'commit', '-am', 'Main edits');
      await rejectionOf(runFixtureGit(project, 'merge', 'side'));
      const siblingIndex = await runFixtureGit(project, 'ls-files', '-u', '--', 'other.txt');
      await client.post('/api/v1/git/conflict/accept', { ...target, file: '*.txt', side: 'theirs' });
      expect(await readFile(join(project, '*.txt'), 'utf8')).toBe('theirs\n');
      expect(await runFixtureGit(project, 'ls-files', '-u', '--', 'other.txt')).toBe(siblingIndex);
      await writeFile(join(project, '*.txt'), 'resolved\n');
      await client.post('/api/v1/git/conflict/resolve', { ...target, file: '*.txt' });
      expect(await runFixtureGit(project, 'show', ':*.txt')).toBe('resolved\n');
      expect(await runFixtureGit(project, 'ls-files', '-u', '--', 'other.txt')).toBe(siblingIndex);
      expect(await readFile(join(project, 'other.txt'), 'utf8')).toContain('<<<<<<<');
    }, { executionBackend, projectRoots: 'separate' });
  }, 60_000);

  test(`Git review loads bounded files independently without exhausting the document (${executionBackend})`, async () => {
    await withIntegrationFixture(`git-body-limit-${executionBackend}`, async fixture => {
      const { client } = fixture;
      const project = fixture.executionDirs.project;
      const target = { executorId: client.executorId, project };
      await initializeFixtureRepository(project);
      const plain = `${'x'.repeat(9999)}\n`.repeat(250);
      for (const [file, content] of [['a.txt', plain], ['b.txt', plain], ['escaped.txt', plain.replaceAll('x', '\t')], ['small.txt', 'small change\n']]) {
        await writeFile(join(project, file), content);
      }
      const snapshot = await client.post<ExecutionGitResults['getWorkbenchSnapshot']>('/api/v1/git/workbench/snapshot', { ...target, mode: 'working', context: 5 });
      if (snapshot.status !== 'ready') throw new Error('Expected workbench');
      expect(snapshot.reviewSummary.limits.maxLoadedPatchBytes).toBe(10_000_000);
      const document: GitReviewDocumentRef = { executorId: client.executorId, instanceId: snapshot.instanceId, documentId: snapshot.reviewSummary.documentId };
      let loadedBytes = 0;
      for (const file of ['a.txt', 'b.txt', 'escaped.txt', 'small.txt']) {
        const response = await client.post<ExecutionGitResults['getReviewDocumentFileBodies']>('/api/v1/git/review-documents/files', { ...target, document, files: [file], purpose: 'visible' });
        if (response.status !== 'ready') throw new Error('Expected ready review body');
        expect(response.errors).toEqual({});
        const body = response.files[file];
        expect(body.bodyState).toBe(file === 'escaped.txt' ? 'too-large' : 'loaded');
        expect(body.limitReason).toBe(file === 'escaped.txt' ? 'file-too-many-bytes' : undefined);
        loadedBytes += body.patchBytes;
      }
      expect(loadedBytes).toBeGreaterThan(GIT_MAX_RESULT_BYTES);
    }, { executionBackend, projectRoots: 'separate' });
  }, 60_000);

  test(`Git HTTP rejects oversized results without retiring the executor (${executionBackend})`, async () => {
    await withIntegrationFixture(`git-result-limit-${executionBackend}`, async fixture => {
      const { client } = fixture;
      const project = fixture.executionDirs.project;
      const target = { executorId: client.executorId, project };
      await initializeFixtureRepository(project);
      const message = join(project, '.git', 'oversized-message');
      await writeFile(message, 'x'.repeat(GIT_MAX_RESULT_BYTES));
      await runFixtureGit(project, 'commit', '--allow-empty', '-q', '-F', message);
      expect(await rejectionOf(client.post('/api/v1/git/history/commits', target))).toMatchObject({ status: 413, body: { errorCode: 'GIT_RESULT_TOO_LARGE' } });
      expect(await client.get(`/api/v1/git/status?${new URLSearchParams(target)}`))
        .toMatchObject({ executorId: client.executorId, branch: 'main' });
    }, { executionBackend, projectRoots: 'separate' });
  }, 60_000);

  test(`Git HTTP reads, staging, mutations and documents belong to the selected executor (${executionBackend})`, async () => {
    await withIntegrationFixture(`git-http-${executionBackend}`, async fixture => {
      const { client } = fixture;
      const executorId = client.executorId;
      const project = fixture.executionDirs.project;
      const target = { executorId, project };
      const query = new URLSearchParams(target);
      await initializeFixtureRepository(project);
      if (executorId !== 'local') await initializeFixtureRepository(fixture.dirs.project);
      const head = await runFixtureGit(project, 'rev-parse', 'HEAD');
      const file = '-literal [file].txt';
      await writeFile(join(project, file), 'no newline');
      const status = await client.get<ExecutionGitResults['getStatus']>(`/api/v1/git/status?${query}`);
      expect(status).toMatchObject({ executorId, branch: 'main', untracked: [file] });
      const snapshot = await client.post<ExecutionGitResults['getWorkbenchSnapshot']>('/api/v1/git/workbench/snapshot', { ...target, mode: 'working', context: 5 });
      if (snapshot.status !== 'ready') throw new Error('Expected workbench');
      const document: GitReviewDocumentRef = { executorId, instanceId: snapshot.instanceId, documentId: snapshot.reviewSummary.documentId };
      const bodies = await client.post<ExecutionGitResults['getReviewDocumentFileBodies']>('/api/v1/git/review-documents/files', { ...target, document, files: [file], purpose: 'visible' });
      if (bodies.status !== 'ready') throw new Error('Expected review body');
      const body = bodies.files[file];
      expect(body.patch).toContain('\\ No newline at end of file');
      const stage = { ...target, file, document, bodyFingerprint: body.bodyFingerprint, patchDigest: body.patchDigest, mode: 'stage', hunkIndex: 0, contextLines: 5 };
      expect(await rejectionOf(client.post('/api/v1/git/stage-hunk', { ...stage, patchDigest: '0'.repeat(64) }))).toMatchObject({ status: 409, body: { errorCode: 'GIT_STALE_DOCUMENT' } });
      await client.post('/api/v1/git/stage-hunk', stage);
      expect(await runFixtureGit(project, 'show', `:${file}`)).toBe('no newline');
      await client.post('/api/v1/git/commit-index', { ...target, message: 'Commit exact displayed bytes' });
      expect(await readFile(join(project, file), 'utf8')).toBe('no newline');
      expect(await runFixtureGit(project, 'rev-list', '--count', 'HEAD')).toBe('2\n');
      if (executorId !== 'local') expect(await runFixtureGit(fixture.dirs.project, 'rev-list', '--count', 'HEAD')).toBe('1\n');

      const history = await client.post<ExecutionGitResults['getHistoryCommits']>('/api/v1/git/history/commits', { ...target });
      expect(history.commits).toHaveLength(2);
      const comparison = await client.post<ExecutionGitResults['getComparisonSnapshot']>('/api/v1/git/comparisons/snapshot', { ...target, from: { kind: 'revision', revision: head.trim() }, to: { kind: 'revision', revision: 'HEAD' }, mode: 'direct' });
      expect(comparison).toMatchObject({ executorId, status: 'ready', files: [{ path: file }] });
      expect(await client.get(`/api/v1/git/file-history?${query}&file=${encodeURIComponent(file)}`)).toMatchObject({ executorId, commits: [{ subject: 'Commit exact displayed bytes' }] });
      expect(await client.get(`/api/v1/git/blame?${query}&file=${encodeURIComponent(file)}`)).toMatchObject({ executorId, lines: [{ content: 'no newline' }] });
      expect(await client.get(`/api/v1/git/refs?${query}`)).toMatchObject({ executorId, refs: [{ name: 'main' }] });

      const worktreePath = join(project, 'linked');
      await client.post('/api/v1/git/worktrees/create', { ...target, worktreePath, branch: 'linked' });
      const worktrees = await client.get<ExecutionGitResults['getWorktrees']>(`/api/v1/git/worktrees?${query}`);
      expect(worktrees.worktrees.some(item => item.path === worktreePath)).toBe(true);
      await client.post('/api/v1/git/worktrees/remove', { ...target, worktreePath });
      const outside = join(fixture.dirs.root, 'outside');
      await mkdir(outside);
      expect(await rejectionOf(client.post('/api/v1/git/worktrees/create', { ...target, worktreePath: join(outside, 'escape'), branch: 'escape' }))).toMatchObject({ status: 403 });
      expect(await rejectionOf(client.get(`/api/v1/git/status?${query}&executorId=local`))).toMatchObject({ status: 400 });
      expect(await rejectionOf(client.post('/api/v1/git/commit-index', { ...target, message: 'not dispatched', shell: 'unexpected' }))).toMatchObject({ status: 400 });

      if (executorId !== 'local') {
        expect(await rejectionOf(client.get(`/api/v1/git/status?${new URLSearchParams({ executorId, project: fixture.dirs.project })}`))).toMatchObject({ status: 403 });
        await fixture.crashAndRestartExecutorWorker();
        expect(await rejectionOf(client.post('/api/v1/git/review-documents/files', { ...target, document, files: [file], purpose: 'visible' }))).toMatchObject({ status: 409, body: { errorCode: 'GIT_STALE_DOCUMENT' } });
        expect(await client.get(`/api/v1/git/status?${query}`)).toMatchObject({ executorId, branch: 'main' });
      }
    }, { executionBackend, projectRoots: 'separate' });
  }, 60_000);

  test(`Git HTTP stash actions act on the listed stash and reject stale selections (${executionBackend})`, async () => {
    await withIntegrationFixture(`git-stash-${executionBackend}`, async fixture => {
      const { client } = fixture;
      const executorId = client.executorId;
      const project = fixture.executionDirs.project;
      const target = { executorId, project };
      const query = new URLSearchParams(target);
      await initializeFixtureRepository(project);
      if (executorId !== 'local') await initializeFixtureRepository(fixture.dirs.project);
      for (const name of ['first', 'second']) {
        await writeFile(join(project, 'example.txt'), `${name}\n`);
        await runFixtureGitAt(project, '2026-01-01T00:00:00Z', 'stash', 'push', '-m', name);
      }
      const list = async () => (await client.get<ExecutionGitResults['getStashes']>(`/api/v1/git/stashes?${query}`)).stashes;
      const action = (stash: GitStashEntry) => ({ ...target, stashRef: stash.ref, expectedHash: stash.hash });
      const [second, first] = await list();
      expect([second, first].map(stash => ({ ref: stash!.ref, message: stash!.message, date: stash!.date }))).toEqual([
        { ref: 'stash@{0}', message: 'On main: second', date: '2026-01-01 00:00:00 +0000' },
        { ref: 'stash@{1}', message: 'On main: first', date: '2026-01-01 00:00:00 +0000' },
      ]);

      await client.post('/api/v1/git/stash/drop', action(first!));
      expect((await list()).map(stash => stash.hash)).toEqual([second!.hash]);

      await writeFile(join(project, 'example.txt'), 'third\n');
      await runFixtureGit(project, 'stash', 'push', '-m', 'third');
      expect(await rejectionOf(client.post('/api/v1/git/stash/pop', action(second!)))).toMatchObject({ status: 409, body: { errorCode: 'GIT_STALE_STASH' } });
      const current = await list();
      expect(current.map(stash => stash.message)).toEqual(['On main: third', 'On main: second']);

      await client.post('/api/v1/git/stash/apply', action(current[1]!));
      expect(await readFile(join(project, 'example.txt'), 'utf8')).toBe('second\n');
      expect(await list()).toEqual(current);
      if (executorId !== 'local') expect(await runFixtureGit(fixture.dirs.project, 'stash', 'list')).toBe('');
    }, { executionBackend, projectRoots: 'separate' });
  }, 60_000);
}
