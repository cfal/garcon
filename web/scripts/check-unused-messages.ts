import { readFileSync, readdirSync } from 'node:fs';
import { join, resolve } from 'node:path';

export function findUnusedTranslationKeys(webDir: string): string[] {
	const used = new Set<string>();
	const skip = new Set(['paraglide', '__tests__']);
	function visit(directory: string): void {
		for (const entry of readdirSync(directory, { withFileTypes: true })) {
			const path = join(directory, entry.name);
			if (entry.isDirectory()) {
				if (!skip.has(entry.name)) visit(path);
			} else if (/\.(ts|svelte)$/.test(entry.name) && !/\.test\.ts$/.test(entry.name)) {
				for (const [name] of readFileSync(path, 'utf8').matchAll(/[A-Za-z_]\w*/g)) used.add(name);
			}
		}
	}
	visit(resolve(webDir, 'src'));
	const messages = JSON.parse(readFileSync(resolve(webDir, 'messages/en.json'), 'utf8')) as Record<
		string,
		unknown
	>;
	return Object.keys(messages).filter((key) => !key.startsWith('$') && !used.has(key));
}

if (import.meta.main) {
	const webDir = process.argv[2] ? resolve(process.argv[2]) : resolve(import.meta.dir, '..');
	const unused = findUnusedTranslationKeys(webDir);
	if (unused.length > 0) {
		console.log(unused.join('\n'));
		process.exitCode = 1;
	}
}
