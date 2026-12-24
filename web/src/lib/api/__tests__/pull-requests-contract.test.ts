import { expect, it, vi } from 'vitest';
import { ghApiGet } from '../gh.js';
import { listPullRequests } from '../pull-requests.js';
import { ghOperationTimeoutMs } from '$shared/git-execution';
vi.mock('../gh.js', () => ({ ghApiGet: vi.fn() }));
it('lists the selected checkout through the scoped GitHub API', async () => {
	const signal = new AbortController().signal;
	await listPullRequests({ executorId: 'remote', projectPath: '/work/a & b' }, { signal });
	expect(ghApiGet).toHaveBeenCalledExactlyOnceWith(
		'remote',
		'/api/v1/gh/pull-requests?executorId=remote&project=%2Fwork%2Fa+%26+b',
		{ signal, timeoutMs: ghOperationTimeoutMs('listPullRequests') },
	);
});
