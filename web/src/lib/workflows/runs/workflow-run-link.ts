export function workflowRunHref(runId: string): string {
	return `/?${new URLSearchParams({ workflowRun: runId })}`;
}

export function selectedWorkflowRunFromUrl(url: Pick<URL, 'searchParams'>): string | null {
	const ids = url.searchParams.getAll('workflowRun');
	if (ids.length !== 1) return null;
	const id = ids[0];
	return id.length <= 128 && /^[A-Za-z0-9_-]+$/.test(id) ? id : null;
}
