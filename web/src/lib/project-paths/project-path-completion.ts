import { browseDirectory } from '$lib/api/files.js';
import { dropTrailingHighSurrogate } from '$lib/utils/text-truncation.js';
import { splitTypedDirectoryPath } from './directory-location.js';

interface ProjectPathCompletionTarget {
	readonly executorId: string;
	readonly filesAvailable: boolean;
	readonly pathContextKey?: string;
	projectPath: string;
	showBrowser: boolean;
}

export class ProjectPathCompletionController {
	#matches: string[] = [];
	#index = 0;
	#generation = 0;
	#contextKey: string | undefined;

	constructor(private readonly target: ProjectPathCompletionTarget) {}

	reset(): void {
		this.#matches = [];
		this.#index = 0;
		this.#generation += 1;
	}

	async complete(): Promise<void> {
		const { executorId, projectPath: raw, filesAvailable, pathContextKey } = this.target;
		if (this.#contextKey !== pathContextKey) {
			this.reset();
			this.#contextKey = pathContextKey;
		}
		if (!filesAvailable || !raw) return;
		if (this.#matches.length > 1) {
			this.#index = (this.#index + 1) % this.#matches.length;
			this.target.projectPath = this.#matches[this.#index];
			return;
		}
		const generation = this.#generation;
		const typed = splitTypedDirectoryPath(raw);
		const parentDir = typed.directory;
		const partial = typed.partial.toLowerCase();

		try {
			const entries = await browseDirectory(parentDir, undefined, executorId);
			if (
				this.#generation !== generation ||
				this.target.pathContextKey !== pathContextKey ||
				this.target.executorId !== executorId ||
				!this.target.filesAvailable ||
				this.target.projectPath !== raw
			)
				return;
			const matches = entries
				.filter((entry) => !partial || entry.name.toLowerCase().startsWith(partial))
				.map((entry) => entry.path);
			if (matches.length === 1) {
				this.target.projectPath = matches[0] + '/';
				this.#matches = [];
			} else if (matches.length > 1) {
				const common = longestCommonPrefix(matches);
				if (common.length > raw.length) this.target.projectPath = common;
				this.#matches = matches;
				this.#index = 0;
				this.target.showBrowser = true;
			}
		} catch {
		}
	}
}

function longestCommonPrefix(strings: string[]): string {
	let prefix = strings[0];
	for (const value of strings.slice(1)) {
		while (!value.startsWith(prefix)) prefix = prefix.slice(0, -1);
	}
	return dropTrailingHighSurrogate(prefix);
}
