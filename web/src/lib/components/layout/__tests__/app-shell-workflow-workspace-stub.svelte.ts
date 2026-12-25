export class AppShellWorkflowWorkspaceStub {
	libraryOpen = $state(false);
	ownerReady = $state(false);
	ownerEpoch = $state(0);

	showLibrary(): void {
		this.libraryOpen = true;
	}

	closeLibrary(): void {
		this.libraryOpen = false;
	}
}
