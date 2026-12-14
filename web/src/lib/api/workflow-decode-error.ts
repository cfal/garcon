export class WorkflowDecodeError extends Error {
	constructor(path: string) {
		super(`Invalid workflow response at ${path}`);
		this.name = 'WorkflowDecodeError';
	}
}
