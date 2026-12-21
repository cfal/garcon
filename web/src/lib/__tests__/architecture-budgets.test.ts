import { existsSync, readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, test } from 'vitest';

const MAX_LINES = 1000;

const GRANDFATHER: Record<string, number> = {
};

const SKIP_DIRS = new Set(['__tests__', 'node_modules', 'paraglide']);

function productionFiles(directory: string): string[] {
	return readdirSync(directory, { withFileTypes: true }).flatMap((entry) => {
		const path = join(directory, entry.name);
		if (entry.isDirectory()) return SKIP_DIRS.has(entry.name) ? [] : productionFiles(path);
		if (entry.name.endsWith('.test.ts')) return [];
		return entry.name.endsWith('.ts') || entry.name.endsWith('.svelte') ? [path] : [];
	});
}

function lineCount(file: string): number {
	return readFileSync(file, 'utf8').split('\n').length;
}

const files = productionFiles('src/lib');

describe('web architecture budgets', () => {
	test('discovers a plausible number of production files', () => {
		expect(files.length).toBeGreaterThan(100);
	});

	test('no production file exceeds its line budget', () => {
		for (const file of files) {
			const ceiling = GRANDFATHER[file.replaceAll('\\', '/')] ?? MAX_LINES;
			const lines = lineCount(file);
			expect(lines, `${file} has ${lines} lines (ceiling ${ceiling})`).toBeLessThanOrEqual(ceiling);
		}
	});

	test('grandfather entries stay above the budget and reference real files', () => {
		for (const [file, ceiling] of Object.entries(GRANDFATHER)) {
			expect(existsSync(file), `grandfathered file missing; remove it: ${file}`).toBe(true);
			expect(ceiling).toBeGreaterThan(MAX_LINES);
			const lines = lineCount(file);
			expect(
				lines,
				`${file} is ${lines} lines, at or below ${MAX_LINES}; remove it from GRANDFATHER`,
			).toBeGreaterThan(MAX_LINES);
		}
	});
});
