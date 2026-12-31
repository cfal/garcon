import { describe, expect, it } from 'vitest';
import {
	resolveFileLinkFromFile,
	resolveFileLinkTarget,
	resolveImageFileTarget,
	resolveImageFileFromFile,
} from '$lib/chat/file-links/file-link-resolver.js';

const opts = {
	fileRootPath: '/workspace',
	sourceDirectoryPath: '/workspace/current',
};

describe('Markdown image file targets', () => {
	const context = { executorId: 'worker', executorContextKey: 'synthetic-worker-context' };
	it('resolves executor-qualified chat and file-relative images', () => {
		expect(resolveImageFileTarget('../shared/capture%20one.PNG', { ...opts, ...context })).toEqual({
			...context,
			projectPath: '/workspace',
			filePath: 'shared/capture one.PNG',
		});
		expect(
			resolveImageFileFromFile('../images/capture.png', {
				...context,
				fileRootPath: '/workspace',
				sourceFilePath: 'project/docs/guide.md',
			}),
		).toEqual({
			...context,
			projectPath: '/workspace',
			filePath: 'project/images/capture.png',
		});
	});

	it.each(['../../outside.png', '/outside.png', '/workspace/%2e%2e/example.png'])(
		'reports the accessible root for blocked image %s',
		(href) => {
			expect(resolveImageFileTarget(href, { ...opts, ...context })).toEqual({
				blockedReason: 'outside-root',
				fileRootPath: opts.fileRootPath,
			});
		},
	);

	it.each([
		'notes.txt',
		'https://example.com/a.png',
		'data:image/png;base64,x',
		'%ZZ',
	])('rejects %s', (href) => {
		expect(resolveImageFileTarget(href, { ...opts, ...context })).toBeNull();
	});

	it('requires an explicit executor', () => {
		expect(
			resolveImageFileTarget('capture.png', { ...opts, ...context, executorId: '' }),
		).toBeNull();
	});

	it.each(['//server/share/workspace', '\\\\server\\share\\workspace'])(
		'preserves UNC root %s for chat and document images',
		(fileRootPath) => {
			expect(
				resolveImageFileTarget('capture.png', {
					...context,
					fileRootPath,
					sourceDirectoryPath: `${fileRootPath}/project`,
				}),
			).toEqual({
				...context,
				projectPath: '//server/share/workspace',
				filePath: 'project/capture.png',
			});
			expect(
				resolveImageFileFromFile('../images/capture.png', {
					...context,
					fileRootPath,
					sourceFilePath: 'project/docs/guide.md',
				}),
			).toEqual({
				...context,
				projectPath: '//server/share/workspace',
				filePath: 'project/images/capture.png',
			});
			expect(
				resolveImageFileTarget('../../outside.png', {
					...context,
					fileRootPath,
					sourceDirectoryPath: `${fileRootPath}/project`,
				}),
			).toEqual({ blockedReason: 'outside-root', fileRootPath: '//server/share/workspace' });
		},
	);

	it('preserves a UNC share root without crossing into another share', () => {
		const fileRootPath = '//server/share/';
		expect(
			resolveImageFileTarget('../capture.png', {
				...context,
				fileRootPath,
				sourceDirectoryPath: '//server/share/project',
			}),
		).toEqual({ ...context, projectPath: fileRootPath, filePath: 'capture.png' });
		expect(
			resolveImageFileTarget('capture.png', {
				...context,
				fileRootPath,
				sourceDirectoryPath: '//server/other/project',
			}),
		).toBeNull();
	});
});

describe('resolveFileLinkTarget', () => {
	it('resolves absolute UNC links from chat and file without allowing traversal', () => {
		const uncOpts = {
			fileRootPath: '//server/share',
			sourceDirectoryPath: '//server/share/project',
		};
		expect(resolveFileLinkTarget('//server/share/report.md:42:7', uncOpts)).toMatchObject({
			relativePath: 'report.md',
			line: 42,
			col: 7,
		});
		expect(
			resolveFileLinkFromFile('%2F%2Fserver%2Fshare%2Freport.md', {
				fileRootPath: uncOpts.fileRootPath,
				sourceFilePath: 'project/guide.md',
			}),
		).toMatchObject({ relativePath: 'report.md' });
		expect(
			resolveFileLinkTarget('//server/share/project/../outside.md', {
				fileRootPath: '//server/share/project',
				sourceDirectoryPath: '//server/share/project',
			}),
		).toBeNull();
	});

	it.each([
		['.', 'current'],
		['./assets/', 'current/assets'],
		['..', '.'],
		['/workspace', '.'],
		['/workspace/', '.'],
		['/workspace/current/..', '.'],
	])('resolves directory link %s relative to the correct root', (href, relativePath) => {
		expect(resolveFileLinkTarget(href, opts)).toMatchObject({ relativePath });
	});

	it.each([
		['/', '/'],
		['C:/', '/C:/'],
		['C:/workspace', '/C:/workspace'],
		['//server/share/', '//server/share'],
	])('accepts the exact root %s', (fileRootPath, href) => {
		expect(resolveFileLinkTarget(href, { fileRootPath, sourceDirectoryPath: fileRootPath }))
			.toMatchObject({ relativePath: '.' });
	});

	it('resolves absolute links under the configured base', () => {
		expect(resolveFileLinkTarget('/workspace/other/README.md', opts)).toMatchObject({
			fileRootPath: '/workspace',
			relativePath: 'other/README.md',
		});
	});

	it('normalizes dot segments in absolute links under the configured base', () => {
		expect(resolveFileLinkTarget('/workspace/current/../shared/README.md', opts)).toMatchObject({
			fileRootPath: '/workspace',
			relativePath: 'shared/README.md',
		});
	});

	it('resolves relative links from the chat project', () => {
		expect(resolveFileLinkTarget('src/main.ts', opts)).toMatchObject({
			fileRootPath: '/workspace',
			relativePath: 'current/src/main.ts',
		});
	});

	it('allows relative links to sibling paths under the configured base', () => {
		expect(resolveFileLinkTarget('../shared/README.md', opts)).toMatchObject({
			fileRootPath: '/workspace',
			relativePath: 'shared/README.md',
		});
	});

	it('rejects paths outside the configured base', () => {
		expect(resolveFileLinkTarget('/tmp/secret.txt', opts)).toBeNull();
		expect(resolveFileLinkTarget('../../tmp/secret.txt', opts)).toBeNull();
	});

	it('preserves line and column suffixes', () => {
		expect(resolveFileLinkTarget('../shared/README.md:42:7', opts)).toMatchObject({
			relativePath: 'shared/README.md',
			line: 42,
			col: 7,
		});
	});

	it('resolves encoded absolute paths', () => {
		expect(resolveFileLinkTarget('%2Fworkspace%2Fshared%20docs%2FREADME.md', opts)).toMatchObject({
			fileRootPath: '/workspace',
			relativePath: 'shared docs/README.md',
		});
	});

	it('rejects links when the chat project is outside the base', () => {
		expect(
			resolveFileLinkTarget('README.md', {
				fileRootPath: '/workspace',
				sourceDirectoryPath: '/tmp/current',
			}),
		).toBeNull();
	});
});

describe('resolveFileLinkFromFile', () => {
	const fileOpts = {
		fileRootPath: '/workspace/project',
		sourceFilePath: 'docs/guides/current.md',
	};

	it.each([
		['current.md', 'docs/guides/current.md'],
		['.', 'docs/guides'],
		['../', 'docs'],
		['../../', '.'],
		['sibling.md', 'docs/guides/sibling.md'],
		['child/topic.md', 'docs/guides/child/topic.md'],
		['../README.md', 'docs/README.md'],
		['../../README.md', 'README.md'],
		['/workspace/project/assets/logo.png', 'assets/logo.png'],
		['encoded%20name.md', 'docs/guides/encoded name.md'],
	] as const)('resolves %s relative to the containing file', (href, relativePath) => {
		expect(resolveFileLinkFromFile(href, fileOpts)).toMatchObject({
			fileRootPath: '/workspace/project',
			relativePath,
		});
	});

	it('preserves line and column suffixes', () => {
		expect(resolveFileLinkFromFile('../src/main.ts:42:7', fileOpts)).toMatchObject({
			relativePath: 'docs/src/main.ts',
			line: 42,
			col: 7,
		});
		expect(resolveFileLinkFromFile('../src/main.ts#L15', fileOpts)).toMatchObject({
			relativePath: 'docs/src/main.ts',
			line: 15,
		});
	});

	it.each([
		'../../../outside.md',
		'..%2F..%2F..%2Foutside.md',
		'/tmp/outside.md',
		'https://example.com/file.md',
		'file:///workspace/project/README.md',
		'javascript:alert(1)',
		'//example.com/file.md',
		'',
		'../../../',
		'%ZZ',
	])('rejects an unsafe or non-file href: %s', (href) => {
		expect(resolveFileLinkFromFile(href, fileOpts)).toBeNull();
	});

	it.each(['../../../outside.md', '/tmp/source.md', '.'])(
		'rejects a source file path outside the canonical root: %s',
		(sourceFilePath) => {
			expect(
				resolveFileLinkFromFile('README.md', {
					fileRootPath: '/workspace/project',
					sourceFilePath,
				}),
			).toBeNull();
		},
	);

	it('supports Windows roots and separators', () => {
		const windowsOpts = {
			fileRootPath: 'C:\\workspace\\project',
			sourceFilePath: 'docs\\guide.md',
		};

		expect(resolveFileLinkFromFile('sibling.md', windowsOpts)).toMatchObject({
			fileRootPath: 'C:/workspace/project',
			relativePath: 'docs/sibling.md',
		});
		expect(resolveFileLinkFromFile('C:\\workspace\\project\\README.md', windowsOpts)).toMatchObject(
			{ relativePath: 'README.md' },
		);
		expect(resolveFileLinkFromFile('C:/Windows/system.ini', windowsOpts)).toBeNull();
	});

	it('preserves a Windows drive root', () => {
		expect(
			resolveFileLinkFromFile('../README.md', {
				fileRootPath: 'C:\\',
				sourceFilePath: 'docs\\guide.md',
			}),
		).toMatchObject({
			fileRootPath: 'C:/',
			relativePath: 'README.md',
		});
	});
});
