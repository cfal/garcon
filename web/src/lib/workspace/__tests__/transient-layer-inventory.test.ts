import { readFileSync, readdirSync, statSync } from 'node:fs';
import { join, relative } from 'node:path';
import { beforeAll, describe, expect, it } from 'vitest';
import {
	CUSTOM_TRANSIENT_SOURCES,
	GLOBAL_KEYBOARD_OWNER,
	TRANSIENT_BACKDROP_SOURCES,
	TRANSIENT_PRIMITIVE_CONTENT,
} from './transient-layer-inventory.js';

const sourceRoot = join(process.cwd(), 'src/lib');

function productionSources(directory = sourceRoot): string[] {
	return readdirSync(directory).flatMap((entry) => {
		const path = join(directory, entry);
		if (entry === '__tests__') return [];
		if (statSync(path).isDirectory()) return productionSources(path);
		return /\.(svelte|ts)$/.test(entry) ? [path] : [];
	});
}

const productionSourcePaths = productionSources();
let productionSourcesByPath = new Map<string, string>();

beforeAll(() => {
	productionSourcesByPath = new Map(
		productionSourcePaths.map((path) => [path, readFileSync(path, 'utf8')]),
	);
}, 30_000);

function productionSource(path: string): string {
	const contents = productionSourcesByPath.get(path);
	if (contents === undefined) throw new Error(`Missing production source: ${path}`);
	return contents;
}

function source(path: string): string {
	return productionSource(join(sourceRoot, path));
}

describe('transient layer inventory', () => {
	it('keeps one global keyboard listener', () => {
		const owners = productionSourcePaths
			.filter((path) =>
				/window\.addEventListener\(['"]keydown|<svelte:window[^>]*onkeydown/.test(
					productionSource(path),
				),
			)
			.map((path) => relative(sourceRoot, path));

		expect(owners).toEqual([GLOBAL_KEYBOARD_OWNER]);
	});

	it('registers every shared transient primitive', () => {
		for (const path of TRANSIENT_PRIMITIVE_CONTENT) {
			const contents = source(path);
			expect(contents, path).toContain('getOptionalTransientLayers');
			expect(contents, path).toContain('transientLayers.register');
		}
	});

	it('keeps every custom transient in the typed registry', () => {
		for (const path of CUSTOM_TRANSIENT_SOURCES) {
			const contents = source(path);
			expect(contents, path).toContain('transientLayer');
			expect(contents, path).toMatch(/registry: (?:this\.#)?transientLayers\b/);
		}
	});

	it('keeps modal backdrops on the shared visual treatment', () => {
		for (const path of TRANSIENT_BACKDROP_SOURCES) {
			const contents = source(path);
			expect(contents.match(/\btransient-backdrop\b/g), path).toHaveLength(1);
			expect(contents, path).not.toMatch(/\bbg-(?:black|foreground)(?:\/[^\s'"`]+)?\b/);
			expect(contents, path).not.toMatch(/\bbackdrop-blur(?:-[^\s'"`]+)?\b/);
		}
	});

	it('does not restore DOM-query escape ownership', () => {
		for (const path of productionSourcePaths) {
			const contents = productionSource(path);
			expect(contents, relative(sourceRoot, path)).not.toMatch(
				/querySelector(All)?[^\n]*(data-escape-dismiss-layer|data-slot=.dialog-content|bits-dialog)/,
			);
		}
	});
});
