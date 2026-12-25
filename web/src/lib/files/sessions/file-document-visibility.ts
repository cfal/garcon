import type { WorkspaceLayoutSnapshot } from '$lib/workspace/surface-types.js';
import { visiblePresentationMap } from '$lib/workspace/visible-presentations.js';
import type { FileSessionRegistry } from './file-session-registry.svelte.js';

type PresentedDocumentSource = Pick<
	FileSessionRegistry,
	'get' | 'hasOpenDocuments' | 'documentVisibilityChanged'
>;

export class FileDocumentVisibility {
	#presented = new Set<string>();

	readonly isVisible = (documentId: string): boolean => this.#presented.has(documentId);

	synchronize(
		files: PresentedDocumentSource,
		snapshot: WorkspaceLayoutSnapshot,
		isMobile: boolean,
	): void {
		if (!files.hasOpenDocuments()) {
			this.#presented.clear();
			return;
		}
		const previous = this.#presented;
		this.#presented = presentedFileDocuments(snapshot, isMobile, files);
		for (const id of previous) {
			if (!this.#presented.has(id)) files.documentVisibilityChanged(id);
		}
		for (const id of this.#presented) {
			if (!previous.has(id)) files.documentVisibilityChanged(id);
		}
	}
}

function presentedFileDocuments(
	snapshot: WorkspaceLayoutSnapshot,
	isMobile: boolean,
	files: Pick<FileSessionRegistry, 'get'>,
): Set<string> {
	const documents = new Set<string>();
	for (const id of visiblePresentationMap(snapshot, isMobile ? 'mobile' : 'desktop').values()) {
		const surface = snapshot.surfaces[id];
		if (surface?.type !== 'file') continue;
		const view = files.get(surface.fileSessionId);
		if (view) documents.add(view.documentId);
	}
	return documents;
}
