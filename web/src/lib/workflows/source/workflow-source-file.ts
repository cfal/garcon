import {
	isWorkflowSemanticsVersion,
	WORKFLOW_MAX_BUNDLE_BYTES,
	WORKFLOW_MAX_BUNDLE_FILES,
	type WorkflowBundle,
} from '$shared/workflow-types';
import { decodeWorkflowDefaults } from '$lib/api/workflow-decoders.js';
import { isWorkflowEntryPath, isWorkflowRelativePath } from '$shared/workflow-capture';

export const WORKFLOW_SOURCE_FILE_MAX_BYTES = 8 * WORKFLOW_MAX_BUNDLE_BYTES;

export type WorkflowSourceFileProblem =
	| { kind: 'too-large' }
	| { kind: 'not-json' }
	| { kind: 'not-bundle' }
	| { kind: 'file-count' }
	| { kind: 'invalid-path'; path: string }
	| { kind: 'duplicate-path'; path: string }
	| { kind: 'not-text'; path: string }
	| { kind: 'missing-entry' }
	| { kind: 'over-limit' };

export type WorkflowSourceFileResult =
	{ ok: true; bundle: WorkflowBundle } | { ok: false; problem: WorkflowSourceFileProblem };

const LONE_SURROGATE = /[\uD800-\uDBFF](?![\uDC00-\uDFFF])|(?<![\uD800-\uDBFF])[\uDC00-\uDFFF]/;
const encoder = new TextEncoder();

function isRecord(value: unknown): value is Record<string, unknown> {
	return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function fail(problem: WorkflowSourceFileProblem): WorkflowSourceFileResult {
	return { ok: false, problem };
}

export function parseWorkflowSourceFile(text: string): WorkflowSourceFileResult {
	if (encoder.encode(text).length > WORKFLOW_SOURCE_FILE_MAX_BYTES)
		return fail({ kind: 'too-large' });
	let value: unknown;
	try {
		value = JSON.parse(text);
	} catch {
		return fail({ kind: 'not-json' });
	}
	if (!isRecord(value) || Object.keys(value).some((key) => !['entry', 'files', 'semanticsVersion', 'runDefaults'].includes(key))) {
		return fail({ kind: 'not-bundle' });
	}
	const { entry, files, semanticsVersion } = value;
	let runDefaults: WorkflowBundle['runDefaults'];
	if (value.runDefaults !== undefined) {
		if (!isRecord(value.runDefaults) || Object.keys(value.runDefaults).some((key) => key !== 'inputDefaults'))
			return fail({ kind: 'not-bundle' });
		try {
			runDefaults = decodeWorkflowDefaults(value.runDefaults, 'runDefaults');
		} catch {
			return fail({ kind: 'not-bundle' });
		}
	}
	if (typeof entry !== 'string' || !isRecord(files) ||
		!isWorkflowSemanticsVersion(semanticsVersion)) {
		return fail({ kind: 'not-bundle' });
	}
	if (!isWorkflowEntryPath(entry)) return fail({ kind: 'invalid-path', path: entry });
	const paths = Object.keys(files);
	if (paths.length === 0 || paths.length > WORKFLOW_MAX_BUNDLE_FILES)
		return fail({ kind: 'file-count' });
	const copied: Record<string, string> = {};
	const folded = new Set<string>();
	let bytes = 0;
	for (const path of paths) {
		if (!isWorkflowRelativePath(path)) return fail({ kind: 'invalid-path', path });
		if (folded.has(path.toLowerCase())) return fail({ kind: 'duplicate-path', path });
		folded.add(path.toLowerCase());
		const content = files[path];
		if (typeof content !== 'string' || LONE_SURROGATE.test(content))
			return fail({ kind: 'not-text', path });
		bytes += encoder.encode(path).length + encoder.encode(content).length;
		if (bytes > WORKFLOW_MAX_BUNDLE_BYTES) return fail({ kind: 'over-limit' });
		Object.defineProperty(copied, path, {
			value: content,
			enumerable: true,
			writable: true,
			configurable: true,
		});
	}
	if (!Object.hasOwn(copied, entry)) return fail({ kind: 'missing-entry' });
	return {
		ok: true,
		bundle: { entry, files: copied, semanticsVersion, ...(runDefaults && { runDefaults }) },
	};
}

export function workflowSourceFileText(bundle: WorkflowBundle): string {
	const files: Record<string, string> = {};
	for (const path of Object.keys(bundle.files).sort()) {
		Object.defineProperty(files, path, {
			value: bundle.files[path],
			enumerable: true,
			writable: true,
			configurable: true,
		});
	}
	const inputDefaults = bundle.runDefaults?.inputDefaults;
	return `${JSON.stringify({
		entry: bundle.entry, files, semanticsVersion: bundle.semanticsVersion,
		...(inputDefaults && { runDefaults: { inputDefaults } }),
	}, null, 2)}\n`;
}

export function workflowSourceFileName(name: string): string {
	const slug = name
		.toLowerCase()
		.replace(/[^a-z0-9]+/g, '-')
		.replace(/^-+|-+$/g, '')
		.slice(0, 64);
	return `${slug || 'workflow'}.workflow.json`;
}

export function downloadWorkflowSourceFile(bundle: WorkflowBundle, name: string): void {
	const url = URL.createObjectURL(
		new Blob([workflowSourceFileText(bundle)], { type: 'application/json;charset=utf-8' }),
	);
	try {
		const anchor = document.createElement('a');
		anchor.href = url;
		anchor.download = workflowSourceFileName(name);
		anchor.click();
	} finally {
		URL.revokeObjectURL(url);
	}
}
