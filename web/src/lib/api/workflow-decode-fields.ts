import type { JsonObject, JsonValue } from '$shared/json';
import {
	isWorkflowRunStatus,
	parseWorkflowRunOrigin,
	type WorkflowRunOrigin,
	type WorkflowRunStatus,
} from '$shared/workflow-types';
import { liveWorkflowChatId } from '$lib/workflows/trace/workflow-live-chat-id.js';
import { WorkflowDecodeError } from './workflow-decode-error.js';

export type Decoder<T> = (value: unknown, path: string) => T;

export function record(value: unknown, path: string): Record<string, unknown> {
	if (typeof value !== 'object' || value === null || Array.isArray(value)) {
		throw new WorkflowDecodeError(path);
	}
	return value as Record<string, unknown>;
}

export function text(value: unknown, path: string): string {
	if (typeof value !== 'string') throw new WorkflowDecodeError(path);
	return value;
}

export function integer(value: unknown, path: string): number {
	if (typeof value !== 'number' || !Number.isSafeInteger(value))
		throw new WorkflowDecodeError(path);
	return value;
}

export function positiveInteger(value: unknown, path: string): number {
	if (typeof value !== 'number' || !Number.isSafeInteger(value) || value <= 0) {
		throw new WorkflowDecodeError(path);
	}
	return value;
}

const U32_MAX = 0xffff_ffff;

export function positiveU32(value: unknown, path: string): number {
	const result = positiveInteger(value, path);
	if (result > U32_MAX) throw new WorkflowDecodeError(path);
	return result;
}

export function flag(value: unknown, path: string): boolean {
	if (typeof value !== 'boolean') throw new WorkflowDecodeError(path);
	return value;
}

export function list<T>(value: unknown, path: string, item: Decoder<T>): T[] {
	if (!Array.isArray(value)) throw new WorkflowDecodeError(path);
	return value.map((entry, index) => item(entry, `${path}[${index}]`));
}

export function optional<T>(value: unknown, path: string, decode: Decoder<T>): T | undefined {
	return value === undefined || value === null ? undefined : decode(value, path);
}

export function oneOf<T extends string>(values: readonly T[]): Decoder<T> {
	return (value, path) => {
		if (typeof value !== 'string' || !values.includes(value as T)) {
			throw new WorkflowDecodeError(path);
		}
		return value as T;
	};
}

export function jsonValue(value: unknown, path: string): JsonValue {
	if (value === null || typeof value === 'string' || typeof value === 'boolean') return value;
	if (typeof value === 'number') {
		if (!Number.isFinite(value)) throw new WorkflowDecodeError(path);
		return value;
	}
	if (Array.isArray(value))
		return value.map((entry, index) => jsonValue(entry, `${path}[${index}]`));
	return jsonObject(value, path);
}

export function jsonObject(value: unknown, path: string): JsonObject {
	const source = record(value, path);
	const result: Record<string, JsonValue> = {};
	for (const [key, entry] of Object.entries(source)) {
		result[key] = jsonValue(entry, `${path}.${key}`);
	}
	return result;
}

export function stringRecord(value: unknown, path: string): Record<string, string> {
	const source = record(value, path);
	const result: Record<string, string> = {};
	for (const [key, entry] of Object.entries(source)) result[key] = text(entry, `${path}.${key}`);
	return result;
}

export function runStatus(value: unknown, path: string): WorkflowRunStatus {
	if (!isWorkflowRunStatus(value)) throw new WorkflowDecodeError(path);
	return value;
}

export function liveChatId(value: unknown, path: string): string {
	const id = liveWorkflowChatId(value);
	if (!id) throw new WorkflowDecodeError(path);
	return id;
}

export function runOrigin(value: unknown, path: string): WorkflowRunOrigin {
	return parseWorkflowRunOrigin(value, path, invalidField);
}

function invalidField(path: string): never {
	throw new WorkflowDecodeError(path);
}
