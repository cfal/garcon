import type { WorkspaceMutationPlan } from './workspace-transition-arbiter.js';

export interface WorkspacePublication {
	publish(): void;
	rollback(): void;
}

export interface WorkspaceCommitOptions {
	publication?: WorkspacePublication;
	presentationMode?: 'desktop' | 'mobile';
	requiredPublication?: boolean;
}

export function combineWorkspacePublications(
	publications: readonly (WorkspacePublication | null)[],
): WorkspacePublication {
	const present = publications.filter(
		(publication): publication is WorkspacePublication => publication !== null,
	);
	return {
		publish: () => {
			for (const publication of present) publication.publish();
		},
		rollback: () => {
			for (const publication of present) publication.rollback();
		},
	};
}

export type WorkspaceCommit = (
	mutations: WorkspaceMutationPlan,
	options?: WorkspaceCommitOptions,
) => Promise<boolean>;
