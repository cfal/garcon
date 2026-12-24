export type WorkflowTraceView = 'graph' | 'list';

export interface WorkflowCamera {
	readonly x: number;
	readonly y: number;
	readonly zoom: number;
}

export interface WorkflowTraceViewSnapshot {
	readonly view: WorkflowTraceView;
	readonly selectedId: string | null;
	readonly camera: WorkflowCamera | null;
}

export function parseTraceViewSnapshot(value: unknown): WorkflowTraceViewSnapshot | null {
	if (typeof value !== 'object' || value === null) return null;
	const source = value as Record<string, unknown>;
	const camera = source.camera as Record<string, unknown> | null | undefined;
	const validCamera =
		camera &&
		typeof camera.x === 'number' &&
		typeof camera.y === 'number' &&
		typeof camera.zoom === 'number' &&
		[camera.x, camera.y, camera.zoom].every(Number.isFinite)
			? { x: camera.x, y: camera.y, zoom: camera.zoom }
			: null;
	return {
		view: source.view === 'list' ? 'list' : 'graph',
		selectedId: typeof source.selectedId === 'string' ? source.selectedId : null,
		camera: validCamera,
	};
}

export class WorkflowTraceViewState {
	view = $state<WorkflowTraceView>('graph');
	selectedId = $state<string | null>(null);
	viewportSize: { width: number; height: number } | null = null;
	camera = $state.raw<WorkflowCamera | null>(null);

	constructor(
		snapshot: WorkflowTraceViewSnapshot | null,
		private readonly onChange: () => void = () => {},
	) {
		if (snapshot) {
			this.view = snapshot.view;
			this.selectedId = snapshot.selectedId;
			this.camera = snapshot.camera;
		}
	}

	select(id: string | null): void {
		if (this.selectedId === id) return;
		this.selectedId = id;
		this.onChange();
	}

	setView(view: WorkflowTraceView): void {
		if (this.view === view) return;
		this.view = view;
		this.onChange();
	}

	setCamera(camera: WorkflowCamera): void {
		const current = this.camera;
		if (current && current.x === camera.x && current.y === camera.y && current.zoom === camera.zoom) {
			return;
		}
		this.camera = { x: camera.x, y: camera.y, zoom: camera.zoom };
		this.onChange();
	}

	snapshot(): WorkflowTraceViewSnapshot {
		return { view: this.view, selectedId: this.selectedId, camera: this.camera };
	}
}
