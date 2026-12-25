import { readdirSync, readFileSync } from 'node:fs';
import { join, relative } from 'node:path';
import { parse } from 'svelte/compiler';
import { beforeAll, describe, expect, it } from 'vitest';

interface AwaitNode {
	start: number;
	catch: unknown;
}

function collectSvelteFiles(directory: string): string[] {
	return readdirSync(directory, { withFileTypes: true }).flatMap((entry) => {
		const path = join(directory, entry.name);
		if (entry.isDirectory()) return collectSvelteFiles(path);
		return entry.isFile() && entry.name.endsWith('.svelte') ? [path] : [];
	});
}

function isAwaitNode(value: Record<string, unknown>): value is Record<string, unknown> & AwaitNode {
	return value.type === 'AwaitBlock' && typeof value.start === 'number' && 'catch' in value;
}

function visitAwaitBlocks(value: unknown, visit: (node: AwaitNode) => void): void {
	if (Array.isArray(value)) {
		for (const child of value) visitAwaitBlocks(child, visit);
		return;
	}
	if (!value || typeof value !== 'object') return;

	const record = value as Record<string, unknown>;
	if (isAwaitNode(record)) visit(record);
	for (const child of Object.values(record)) visitAwaitBlocks(child, visit);
}

function sourceLocation(path: string, source: string, offset: number): string {
	const line = source.slice(0, offset).split('\n').length;
	return `${relative(process.cwd(), path)}:${line}`;
}

let svelteSources: Array<{ path: string; source: string }> = [];

beforeAll(() => {
	svelteSources = collectSvelteFiles(join(process.cwd(), 'src')).map((path) => ({
		path,
		source: readFileSync(path, 'utf8'),
	}));
}, 30_000);

describe('Svelte await failure handling', () => {
	it('requires every await block to handle rejection', () => {
		const failures = svelteSources.flatMap(({ path, source }) => {
			if (!/\{\s*#await/.test(source)) return [];
			const ast = parse(source, { modern: true });
			const locations: string[] = [];
			visitAwaitBlocks(ast.fragment, (node) => {
				if (!node.catch) locations.push(sourceLocation(path, source, node.start));
			});
			return locations;
		});

		expect(failures).toEqual([]);
	});
});
