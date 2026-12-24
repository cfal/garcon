import type { WorkflowBundle } from '$shared/workflow-types';
import type { WorkflowManifestState } from '$lib/workflows/manifest/workflow-manifest.svelte.js';
import type { WorkflowValidationState } from '$lib/workflows/validation/workflow-validation.svelte.js';
import * as m from '$lib/paraglide/messages.js';

export type WorkflowEditorStatusTone = 'success' | 'error' | 'warning' | 'processing' | 'neutral';

export interface WorkflowEditorStatus {
	readonly kind:
		| 'capturing'
		| 'capture-failed'
		| 'not-captured'
		| 'stale'
		| 'failed'
		| 'checking'
		| 'not-checked'
		| 'errors'
		| 'warnings'
		| 'ok';
	readonly text: string;
	readonly tone: WorkflowEditorStatusTone;
}

interface WorkflowEditorStatusSource {
	readonly manifest: WorkflowManifestState | null;
	readonly validation: WorkflowValidationState;
	readonly bundle: WorkflowBundle;
}

export function workflowEditorStatus(source: WorkflowEditorStatusSource): WorkflowEditorStatus {
	const { manifest, validation } = source;
	if (manifest) {
		if (manifest.capturing)
			return { kind: 'capturing', text: m.workflow_capture_running(), tone: 'processing' };
		if (!manifest.bundle) {
			return manifest.failure
				? { kind: 'capture-failed', text: m.workflow_validation_capture_failed(), tone: 'error' }
				: { kind: 'not-captured', text: m.workflow_validation_not_captured(), tone: 'warning' };
		}
		if (manifest.stale) return { kind: 'stale', text: m.workflow_capture_stale(), tone: 'warning' };
	}
	if (validation.status === 'failed') {
		return { kind: 'failed', text: m.workflow_validation_failed(), tone: 'error' };
	}
	if (validation.status === 'pending') {
		return { kind: 'checking', text: m.workflow_validation_checking(), tone: 'processing' };
	}
	if (!validation.isCurrent(source.bundle)) {
		return { kind: 'not-checked', text: m.workflow_validation_not_checked(), tone: 'neutral' };
	}
	const errorCount = validation.errorCount;
	if (errorCount > 0) {
		return {
			kind: 'errors',
			text: m.workflow_validation_errors({ count: errorCount }),
			tone: 'error',
		};
	}
	if (validation.diagnostics.length > 0) {
		return {
			kind: 'warnings',
			text: m.workflow_validation_warnings({ count: validation.diagnostics.length }),
			tone: 'warning',
		};
	}
	return { kind: 'ok', text: m.workflow_validation_ok(), tone: 'success' };
}
