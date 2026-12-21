import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import {
	getTree,
	getFileList,
	getFileRevision,
	readContent,
	getContentUrl,
	readText,
	resolveFileIdentity,
	saveText,
	browseDirectory,
	createDirectory,
} from '../files';

vi.stubGlobal('localStorage', {
	getItem: (key: string) =>
		key === 'bearer-token' ? JSON.stringify({ token: 'test-token', epoch: null }) : null,
	setItem: () => {},
	removeItem: () => {},
});

describe('files API contract', () => {
	let fetchMock: ReturnType<typeof vi.fn>;
	const treePayload = {
		fileRootPath: '/workspace',
		homeDirectory: {
			path: '/workspace/users/me',
			breadcrumbs: [
				{ name: 'workspace', path: '/workspace' },
				{ name: 'users', path: '/workspace/users' },
				{ name: 'me', path: '/workspace/users/me' },
			],
		},
		directory: {
			path: '/workspace/project',
			relativePath: 'project',
			parentPath: '/workspace',
			breadcrumbs: [
				{ name: 'workspace', path: '/workspace' },
				{ name: 'project', path: '/workspace/project' },
			],
		},
		entries: [
			{
				name: 'src',
				path: '/workspace/project/src',
				relativePath: 'project/src',
				type: 'directory',
				size: 4096,
				modified: null,
				permissionsRwx: 'rwxr-xr-x',
			},
		],
	};

	function jsonResponse(body: unknown, status = 200) {
		return new Response(JSON.stringify(body), {
			status,
			headers: { 'Content-Type': 'application/json' },
		});
	}

	beforeEach(() => {
		fetchMock = vi.fn();
		vi.stubGlobal('fetch', fetchMock);
	});

	afterEach(() => {
		vi.restoreAllMocks();
	});

	it('getTree calls the base-scoped endpoint without project selectors', async () => {
		fetchMock.mockResolvedValue(jsonResponse(treePayload));

		const result = await getTree();

		expect(result).toEqual(treePayload);
		const [url] = fetchMock.mock.calls[0];
		expect(url).toBe('/api/v1/files/tree');
	});

	it('getTree sends an encoded directory path and forwards the abort signal', async () => {
		fetchMock.mockResolvedValue(jsonResponse(treePayload));
		const controller = new AbortController();

		await getTree({ directoryPath: '/workspace/project/src' }, { signal: controller.signal });

		const [url, options] = fetchMock.mock.calls[0];
		expect(url).toContain('path=%2Fworkspace%2Fproject%2Fsrc');
		expect(options.signal).toBeInstanceOf(AbortSignal);
	});

	it('getTree accepts an explicitly unavailable Home directory', async () => {
		const payload = { ...treePayload, homeDirectory: null };
		fetchMock.mockResolvedValue(jsonResponse(payload));

		await expect(getTree()).resolves.toEqual(payload);
	});

	it('getTree rejects a missing Home directory field', async () => {
		const payload = structuredClone(treePayload);
		Reflect.deleteProperty(payload, 'homeDirectory');
		fetchMock.mockResolvedValue(jsonResponse(payload));

		await expect(getTree()).rejects.toThrow('Invalid file tree response');
	});

	it('getTree rejects inconsistent Home breadcrumbs', async () => {
		for (const homeDirectory of [
			{
				...treePayload.homeDirectory,
				breadcrumbs: [{ name: 'users', path: '/workspace/users' }],
			},
			{
				...treePayload.homeDirectory,
				breadcrumbs: [
					{ name: 'workspace', path: '/workspace' },
					{ name: 'users', path: '/workspace/users' },
				],
			},
		]) {
			fetchMock.mockResolvedValueOnce(jsonResponse({ ...treePayload, homeDirectory }));

			await expect(getTree()).rejects.toThrow('Invalid file tree response');
		}
	});

	it('getTree rejects malformed response fields', async () => {
		fetchMock.mockResolvedValue(
			jsonResponse({ ...treePayload, directory: { ...treePayload.directory, breadcrumbs: [] } }),
		);

		await expect(getTree()).rejects.toThrow('Invalid file tree response');
	});

	it('getTree rejects inconsistent base and directory metadata', async () => {
		fetchMock.mockResolvedValue(
			jsonResponse({
				...treePayload,
				directory: { ...treePayload.directory, relativePath: '', parentPath: null },
			}),
		);

		await expect(getTree()).rejects.toThrow('Invalid file tree response');
	});

	it('getTree rejects malformed entry metadata', async () => {
		fetchMock.mockResolvedValue(
			jsonResponse({
				...treePayload,
				entries: [{ ...treePayload.entries[0], modified: 'not-a-date' }],
			}),
		);

		await expect(getTree()).rejects.toThrow('Invalid file tree response');
	});

	it('getFileList calls GET /api/v1/files/list', async () => {
		const payload = [{ name: 'a.ts', path: '/p/a.ts' }];
		fetchMock.mockResolvedValue(jsonResponse(payload));

		const result = await getFileList({ projectPath: '/p' });

		expect(result).toEqual(payload);
		const [url] = fetchMock.mock.calls[0];
		expect(url).toContain('/api/v1/files/list');
		expect(url).toContain('projectPath=%2Fp');
	});

	it('readText calls GET /api/v1/files/text with path', async () => {
		const payload = { content: 'hello world', path: '/p/a.ts', revision: 'v1:loaded' };
		fetchMock.mockResolvedValue(jsonResponse(payload));

		const result = await readText({ chatId: 'c-1', filePath: '/p/a.ts' });

		expect(result.content).toBe('hello world');
		const [url] = fetchMock.mock.calls[0];
		expect(url).toContain('/api/v1/files/text');
		expect(url).toContain('path=%2Fp%2Fa.ts');
	});

	it('gets and validates ready and missing file revisions', async () => {
		fetchMock
			.mockResolvedValueOnce(jsonResponse({ status: 'ready', revision: 'v1:latest' }))
			.mockResolvedValueOnce(jsonResponse({ status: 'missing' }));

		await expect(getFileRevision({ projectPath: '/p', filePath: 'a.ts' })).resolves.toEqual({
			status: 'ready',
			revision: 'v1:latest',
		});
		await expect(getFileRevision({ projectPath: '/p', filePath: 'a.ts' })).resolves.toEqual({
			status: 'missing',
		});
		expect(fetchMock.mock.calls[0][0]).toContain('/api/v1/files/revision');
	});

	it('rejects malformed revision and text responses', async () => {
		fetchMock
			.mockResolvedValueOnce(jsonResponse({ status: 'ready', revision: 'bad' }))
			.mockResolvedValueOnce(jsonResponse({ content: 'text', path: '/p/a.ts' }));

		await expect(getFileRevision({ projectPath: '/p', filePath: 'a.ts' })).rejects.toThrow(
			'Invalid file revision response',
		);
		await expect(readText({ projectPath: '/p', filePath: 'a.ts' })).rejects.toThrow(
			'Invalid file text response',
		);
	});

	it('reads raw content with its response revision', async () => {
		fetchMock.mockResolvedValue(
			new Response('image', { headers: { 'X-Garcon-File-Revision': 'v1:image' } }),
		);

		const result = await readContent({ projectPath: '/p', filePath: 'image.png' });

		expect(await result.blob.text()).toBe('image');
		expect(result.revision).toBe('v1:image');
	});

	it('rejects raw content without a valid revision header', async () => {
		fetchMock.mockResolvedValue(new Response('image'));

		await expect(readContent({ projectPath: '/p', filePath: 'image.png' })).rejects.toThrow(
			'Invalid file content revision',
		);
	});

	it('builds a content URL with encoded canonical project and file paths', () => {
		expect(
			getContentUrl({
				projectPath: '/workspace/project with spaces',
				filePath: 'assets/logo mark.png',
			}),
		).toBe(
			'/api/v1/files/content?path=assets%2Flogo+mark.png&projectPath=%2Fworkspace%2Fproject+with+spaces',
		);
	});

	it('resolves and validates canonical file identity', async () => {
		fetchMock.mockResolvedValue(
			jsonResponse({
				success: true,
				identity: {
					executorId: 'local',
					canonicalFileRootPath: '/workspace/project',
					normalizedRelativePath: 'src/file.ts',
					type: 'file',
				},
			}),
		);

		await expect(
			resolveFileIdentity({
				chatId: 'chat-1',
				projectPath: null,
				relativePath: 'alias/file.ts',
			}),
		).resolves.toEqual({
			success: true,
			identity: {
				executorId: 'local',
				canonicalFileRootPath: '/workspace/project',
				normalizedRelativePath: 'src/file.ts',
				type: 'file',
			},
		});
		const [url] = fetchMock.mock.calls[0];
		expect(url).toContain('/api/v1/files/identity');
		expect(url).toContain('chatId=chat-1');
		expect(url).toContain('path=alias%2Ffile.ts');
	});

	it('qualifies every file operation with the captured executor, without putting it in the save body', async () => {
		const executorId = '22222222-2222-4222-8222-222222222222';
		const target = { executorId, projectPath: '/worker', filePath: 'a.ts' };
		fetchMock.mockResolvedValueOnce(jsonResponse(treePayload));
		await getTree({ executorId });
		fetchMock.mockResolvedValueOnce(jsonResponse([]));
		await browseDirectory('/worker', undefined, executorId);
		fetchMock.mockResolvedValueOnce(jsonResponse([]));
		await getFileList(target);
		fetchMock.mockResolvedValueOnce(jsonResponse({ status: 'missing' }));
		await getFileRevision(target);
		fetchMock.mockResolvedValueOnce(
			jsonResponse({ content: '', path: '/worker/a.ts', revision: 'v1:read' }),
		);
		await readText(target);
		fetchMock.mockResolvedValueOnce(
			jsonResponse({
				success: true,
				identity: { executorId, canonicalFileRootPath: '/worker', normalizedRelativePath: 'a.ts', type: 'file' },
			}),
		);
		expect((await resolveFileIdentity({ ...target, relativePath: 'a.ts' })).identity.executorId).toBe(
			executorId,
		);
		fetchMock.mockResolvedValueOnce(
			jsonResponse({ success: true, path: '/worker/a.ts', revision: 'v1:saved', message: 'Saved' }),
		);
		await saveText({
			...target,
			content: 'edit',
			expectedRevision: 'v1:read',
			conflictResolution: 'reject',
		});
		expect(JSON.parse(fetchMock.mock.calls.at(-1)![1].body)).not.toHaveProperty('executorId');
		for (const [url] of fetchMock.mock.calls)
			expect(new URL(url, 'http://controller').searchParams.get('executorId')).toBe(executorId);
		expect(new URL(getContentUrl(target), 'http://controller').searchParams.get('executorId')).toBe(
			executorId,
		);
	});

	it('accepts an empty canonical relative path only for a directory', async () => {
		const identity = { executorId: 'local', canonicalFileRootPath: '/workspace', normalizedRelativePath: '' };
		const request = { projectPath: '/workspace', relativePath: '.' };
		for (const type of ['file', 'other', undefined]) {
			fetchMock.mockResolvedValueOnce(jsonResponse({ success: true, identity: { ...identity, type } }));
			await expect(resolveFileIdentity(request)).rejects.toThrow('Invalid file identity response');
		}
		const root = { success: true, identity: { ...identity, type: 'directory' } };
		fetchMock.mockResolvedValueOnce(jsonResponse(root));
		await expect(resolveFileIdentity(request)).resolves.toEqual(root);
	});

	it('rejects an invalid canonical file identity payload', async () => {
		fetchMock.mockResolvedValue(jsonResponse({ success: true, identity: { path: 'file.ts' } }));

		await expect(
			resolveFileIdentity({
				chatId: null,
				projectPath: '/workspace/project',
				relativePath: 'file.ts',
			}),
		).rejects.toThrow('Invalid file identity response');
	});

	it('saveText sends a revision-checked content body', async () => {
		const response = {
			success: true,
			path: '/p/a.ts',
			message: 'File saved successfully',
			revision: 'v1:saved',
		};
		fetchMock.mockResolvedValue(jsonResponse(response));
		const controller = new AbortController();

		const result = await saveText(
			{
				chatId: 'c-1',
				filePath: '/p/a.ts',
				content: 'new content',
				expectedRevision: 'v1:loaded',
				conflictResolution: 'reject',
			},
			{ signal: controller.signal },
		);

		expect(result).toEqual(response);
		const [url, opts] = fetchMock.mock.calls[0];
		expect(url).toContain('/api/v1/files/text');
		expect(opts.method).toBe('PUT');
		expect(opts.signal).toBeInstanceOf(AbortSignal);
		controller.abort();
		expect(opts.signal.aborted).toBe(true);
		expect(JSON.parse(opts.body)).toEqual({
			content: 'new content',
			expectedRevision: 'v1:loaded',
			conflictResolution: 'reject',
		});
	});

	it('preserves a structured file revision conflict', async () => {
		fetchMock.mockResolvedValue(
			jsonResponse(
				{
					success: false,
					error: 'File changed on disk',
					errorCode: 'FILE_REVISION_CONFLICT',
					retryable: false,
				},
				409,
			),
		);

		await expect(
			saveText({
				projectPath: '/p',
				filePath: 'a.ts',
				content: 'local',
				expectedRevision: 'v1:loaded',
				conflictResolution: 'reject',
			}),
		).rejects.toMatchObject({
			status: 409,
			errorCode: 'FILE_REVISION_CONFLICT',
			retryable: false,
		});
	});

	it('browseDirectory preserves the executor, timeout and caller cancellation', async () => {
		const payload = [{ name: 'src', path: '/p/src', type: 'directory' }];
		const timeout = vi.spyOn(AbortSignal, 'timeout');
		const caller = new AbortController();
		const executorId = '22222222-2222-4222-8222-222222222222';
		fetchMock.mockResolvedValue(jsonResponse(payload));

		const result = await browseDirectory('/p', { signal: caller.signal, timeoutMs: 1_234 }, executorId);

		expect(result).toEqual(payload);
		const [url, options] = fetchMock.mock.calls[0];
		expect(url).toBe(`/api/v1/files/browse?path=%2Fp&executorId=${executorId}`);
		expect(timeout).toHaveBeenCalledWith(1_234);
		expect(options.signal.aborted).toBe(false);
		caller.abort();
		expect(options.signal.aborted).toBe(true);
	});

	it('browseDirectory rejects non-array payloads and malformed entries', async () => {
		for (const payload of [
			{ entries: [] },
			[null],
			[{ name: 'src', type: 'directory' }],
			[{ name: '', path: '/p/src', type: 'directory' }],
			[{ name: 'src', path: '/p/src' }],
		]) {
			fetchMock.mockResolvedValue(jsonResponse(payload));
			await expect(browseDirectory('/p')).rejects.toThrow('Invalid directory browse payload');
		}
	});

	it('createDirectory posts the name to the executor-qualified parent', async () => {
		const executorId = '22222222-2222-4222-8222-222222222222';
		const created = { name: 'new project', path: '/worker/new project', type: 'directory' };
		fetchMock.mockResolvedValue(jsonResponse(created, 201));

		await expect(
			createDirectory({ executorId, parentPath: '/worker', name: 'new project' }),
		).resolves.toEqual(created);
		const [url, init] = fetchMock.mock.calls[0];
		const target = new URL(url, 'http://controller');
		expect(target.pathname).toBe('/api/v1/files/directories');
		expect(Object.fromEntries(target.searchParams)).toEqual({ path: '/worker', executorId });
		expect(init.method).toBe('POST');
		expect(JSON.parse(init.body)).toEqual({ name: 'new project' });
	});

	it('createDirectory keeps definite rejections and reports every unconfirmed outcome as unknown', async () => {
		const request = { parentPath: '/p', name: 'src' };
		fetchMock.mockResolvedValue(
			jsonResponse(
				{ success: false, error: 'Exists', errorCode: 'FILE_ALREADY_EXISTS', retryable: false },
				409,
			),
		);
		await expect(createDirectory(request)).rejects.toMatchObject({
			name: 'ApiError',
			status: 409,
			errorCode: 'FILE_ALREADY_EXISTS',
		});

		const unknown = { name: 'ApiMutationOutcomeUnknownError' };
		fetchMock.mockResolvedValue(
			jsonResponse(
				{ success: false, error: 'Unconfirmed', errorCode: 'FILE_CREATE_OUTCOME_UNKNOWN' },
				503,
			),
		);
		await expect(createDirectory(request)).rejects.toMatchObject(unknown);
		fetchMock.mockResolvedValue(new Response('Bad gateway', { status: 502 }));
		await expect(createDirectory(request)).rejects.toMatchObject(unknown);
		fetchMock.mockResolvedValue(jsonResponse({ name: 'src' }, 201));
		await expect(createDirectory(request)).rejects.toMatchObject(unknown);
		fetchMock.mockRejectedValue(new TypeError('Failed to fetch'));
		await expect(createDirectory(request)).rejects.toMatchObject(unknown);
	});

	it('browseDirectory preserves structured API errors', async () => {
		fetchMock.mockResolvedValue(
			jsonResponse(
				{
					success: false,
					error: 'Authentication required',
					errorCode: 'AUTH_REQUIRED',
					retryable: false,
				},
				401,
			),
		);

		await expect(browseDirectory('/p')).rejects.toMatchObject({
			status: 401,
			errorCode: 'AUTH_REQUIRED',
			retryable: false,
		});
	});
});
