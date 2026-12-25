import { beforeAll, describe, expect, it } from 'vitest';
import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';

function sourceFiles(directory: string): string[] {
	return readdirSync(directory, { withFileTypes: true }).flatMap((entry) => {
		const path = join(directory, entry.name);
		if (entry.isDirectory()) return entry.name === '__tests__' ? [] : sourceFiles(path);
		return /\.(?:svelte|ts)$/.test(entry.name) ? [path] : [];
	});
}

let componentSources: Array<{ file: string; source: string }> = [];
let conversationSources: Array<{ file: string; source: string }> = [];

beforeAll(() => {
	componentSources = sourceFiles('src/lib/components').map((file) => ({
		file,
		source: readFileSync(file, 'utf8'),
	}));
	conversationSources = sourceFiles('src/lib/chat/conversation').map((file) => ({
		file,
		source: readFileSync(file, 'utf8'),
	}));
}, 30_000);

describe('accepted input submission boundaries', () => {
	it('keeps accepted input transports out of UI components', () => {
		for (const { file, source } of componentSources) {
			expect(source, file).not.toMatch(
				/\b(?:createQueuedInput|forkRunChat|runChat|steerChat|startChat)\b/,
			);
		}
	});

	it('keeps accepted input transports inside the submission service', () => {
		for (const { file, source } of conversationSources) {
			if (file.endsWith('accepted-input-submission-service.ts')) continue;
			expect(source, file).not.toMatch(
				/\b(?:createQueuedInput|forkRunChat|runChat|steerChat|startChat)\b/,
			);
		}
	});
});
