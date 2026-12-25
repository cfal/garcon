import * as m from '$lib/paraglide/messages.js';
import type { CanonicalFileIdentity } from '$shared/file-contracts';
import type { AppShellStore } from '$lib/stores/app-shell.svelte.js';
import type { NotificationsStore } from '$lib/stores/notifications.svelte.js';
import type { ExecutorsStore } from '$lib/executors/executors-store.svelte.js';
import type { WorkspaceLayoutReader } from '$lib/workspace/surface-types.js';

interface DirectoryLinkOpenerDeps {
	layout: Pick<WorkspaceLayoutReader, 'snapshot'>;
	executors: Pick<ExecutorsStore, 'filesAvailable' | 'pathContextKey'>;
	appShell: Pick<AppShellStore, 'isMobile'>;
	notifications: Pick<NotificationsStore, 'info'>;
	openFiles(): Promise<void>;
	revealDirectory(identity: CanonicalFileIdentity): void;
}

export class DirectoryLinkOpener {
	#generation = 0;

	constructor(private readonly deps: DirectoryLinkOpenerDeps) {}

	readonly captureDirectoryOpen = (executorId: string) => {
		const generation = ++this.#generation;
		const dialogId = this.deps.layout.snapshot.dialogFileSurfaceId;
		const pathContext = this.deps.executors.pathContextKey(executorId);

		const assertExecutorCurrent = (): void => {
			if (
				!this.deps.executors.filesAvailable(executorId) ||
				this.deps.executors.pathContextKey(executorId) !== pathContext
			) {
				throw new Error(m.file_command_executor_unavailable());
			}
		};

		return async (identity: CanonicalFileIdentity): Promise<void> => {
			if (generation !== this.#generation) return;
			assertExecutorCurrent();
			await this.deps.openFiles();
			if (generation !== this.#generation) return;
			assertExecutorCurrent();
			this.deps.revealDirectory(identity);

			if (
				dialogId &&
				!this.deps.appShell.isMobile &&
				this.deps.layout.snapshot.dialogFileSurfaceId === dialogId
			) {
				this.deps.notifications.info(
					m.file_session_opened_in_another_view({ fileName: m.workspace_surface_files() }),
					{ key: 'file-opened-behind-dialog' },
				);
			}
		};
	};

	destroy(): void {
		this.#generation++;
	}
}
