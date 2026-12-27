import type { HttpErrorResponse } from '$shared/http-error';
import { isRecord } from '$shared/json';
import { getAuthToken, canDispatchAuthenticated, notifyAuthRejection } from '$lib/auth/session';
import { appPath } from '$lib/deployment/paths';
export { getAuthToken, setAuthToken, clearAuthToken } from '$lib/auth/session';

const DEFAULT_TIMEOUT_MS = 30_000;

const responseTokens = new WeakMap<Response, string | null>();

export type ApiFetchOptions = RequestInit & { timeoutMs?: number | null };

export function withDefaultTimeout(options: ApiFetchOptions | undefined, timeoutMs: number | null): ApiFetchOptions {
	return options?.timeoutMs === undefined ? { ...options, timeoutMs } : options;
}

interface RequestSignals {
	callerSignal: AbortSignal | null | undefined;
	timeoutSignal: AbortSignal | null;
}

const responseSignals = new WeakMap<Response, RequestSignals>();

function classifyRequestAbort(error: unknown, signals?: RequestSignals): never {
	if (signals?.callerSignal?.aborted) throw error;
	if (signals?.timeoutSignal?.aborted) {
		const reason: unknown = signals.timeoutSignal.reason;
		if (reason instanceof DOMException && reason.name === 'TimeoutError') throw reason;
		throw new DOMException('Request timed out', 'TimeoutError');
	}
	if (error instanceof DOMException && error.name === 'AbortError')
		throw new DOMException('Connection interrupted', 'NetworkError');
	throw error;
}

async function fetchWithTimeout(url: string, options: ApiFetchOptions): Promise<Response> {
	const { timeoutMs = DEFAULT_TIMEOUT_MS, ...init } = options;
	const callerSignal = init.signal;
	const timeoutSignal = timeoutMs === null ? null : AbortSignal.timeout(timeoutMs);
	if (timeoutSignal) init.signal = callerSignal ? AbortSignal.any([callerSignal, timeoutSignal]) : timeoutSignal;
	const signals = { callerSignal, timeoutSignal };
	try {
		const response = await globalThis.fetch(appPath(url), init);
		responseSignals.set(response, signals);
		return response;
	} catch (error) {
		classifyRequestAbort(error, signals);
	}
}

async function readResponseBody<T>(response: Response, read: () => Promise<T>): Promise<T> {
	try {
		return await read();
	} catch (error) {
		classifyRequestAbort(error, responseSignals.get(response));
	}
}

export function readResponseJson<T>(response: Response): Promise<T> {
	return readResponseBody(response, () => response.json() as Promise<T>);
}

export function readResponseText(response: Response): Promise<string> {
	return readResponseBody(response, () => response.text());
}

export function readResponseBlob(response: Response): Promise<Blob> {
	return readResponseBody(response, () => response.blob());
}

export async function apiFetch(url: string, options: ApiFetchOptions = {}): Promise<Response> {
	if (!canDispatchAuthenticated())
		throw new ApiError(401, 'Sign in to continue.', 'AUTH_SESSION_INVALID');
	const token = getAuthToken();

	const headers = new Headers(options.headers);
	if (options.body != null && !(options.body instanceof FormData) && !headers.has('Content-Type')) {
		headers.set('Content-Type', 'application/json');
	}
	if (token && !headers.has('Authorization')) {
		headers.set('Authorization', `Bearer ${token}`);
	}

	const response = await fetchWithTimeout(url, { ...options, headers });
	responseTokens.set(response, headers.get('Authorization')?.replace(/^Bearer /, '') ?? null);
	return response;
}

export function publicApiFetch(url: string, options: ApiFetchOptions = {}): Promise<Response> {
	return fetchWithTimeout(url, options);
}

export class ApiError extends Error {
	status: number;
	errorCode?: string;
	details?: string;
	retryable: boolean;
	payload?: unknown;
	constructor(
		status: number,
		message: string,
		errorCode?: string,
		details?: string,
		retryable = false,
		payload?: unknown,
	) {
		super(message);
		this.name = 'ApiError';
		this.status = status;
		this.errorCode = errorCode;
		this.details = details;
		this.retryable = retryable;
		this.payload = payload;
	}
}

export function isIntermediaryResponse(error: ApiError): boolean {
	return (
		error.errorCode === undefined &&
		(error.status === 408 || error.status === 425 || error.status === 429 || error.status >= 500)
	);
}

export function isDefiniteMutationFailure(
	error: unknown,
	options: {
		unknownCode?: string;
		clientErrorOnly?: 'coded' | 'envelope';
	} = {},
): error is ApiError {
	if (!(error instanceof ApiError) || isIntermediaryResponse(error)) return false;
	if (options.unknownCode !== undefined && error.errorCode === options.unknownCode) return false;
	if (!options.clientErrorOnly) return true;
	if (error.status < 400 || error.status >= 500) return false;
	return options.clientErrorOnly === 'envelope'
		? isHttpErrorResponse(error.payload)
		: Boolean(error.errorCode);
}

export function isTransientRequestFailure(error: unknown): boolean {
	if (error instanceof ApiError) return isIntermediaryResponse(error);
	if (error instanceof TypeError) return true;
	return error instanceof DOMException &&
		(error.name === 'NetworkError' || error.name === 'TimeoutError' || error.name === 'AbortError');
}

export class ApiMutationOutcomeUnknownError extends Error {
	constructor(message: string, options?: ErrorOptions) {
		super(message, options);
		this.name = 'ApiMutationOutcomeUnknownError';
	}
}

function hasErrorCode(code: unknown): code is string {
	return typeof code === 'string' && code.trim().length > 0;
}

function isHttpErrorResponse(value: unknown): value is HttpErrorResponse {
	return (
		isRecord(value) &&
		value.success === false &&
		typeof value.error === 'string' &&
		hasErrorCode(value.errorCode) &&
		typeof value.retryable === 'boolean' &&
		(value.details === undefined || typeof value.details === 'string')
	);
}

export async function parseApiResponse<T>(response: Response): Promise<T> {
	if (!response.ok) {
		let message = response.statusText;
		let errorCode: string | undefined;
		let details: string | undefined;
		let retryable = false;
		let payload: unknown;
		try {
			const body = (await response.json()) as unknown;
			payload = body;
			if (isHttpErrorResponse(body)) {
				message = body.error;
				errorCode = body.errorCode;
				details = body.details;
				retryable = body.retryable;
			} else if (isRecord(body) && typeof body.error === 'string') {
				message = body.error;
				if (hasErrorCode(body.errorCode)) errorCode = body.errorCode;
				if (typeof body.details === 'string') details = body.details;
			}
		} catch (error) {
			const signals = responseSignals.get(response);
			if (signals?.callerSignal?.aborted || signals?.timeoutSignal?.aborted || error instanceof DOMException)
				classifyRequestAbort(error, signals);
		}
		if (responseTokens.has(response))
			notifyAuthRejection(responseTokens.get(response) ?? null, errorCode);
		throw new ApiError(response.status, message, errorCode, details, retryable, payload);
	}
	return readResponseJson<T>(response);
}

export async function apiGet<T>(url: string, options?: ApiFetchOptions): Promise<T> {
	const response = await apiFetch(url, options);
	return parseApiResponse<T>(response);
}

export async function apiPost<T>(
	url: string,
	body?: unknown,
	options?: ApiFetchOptions,
): Promise<T> {
	const response = await apiFetch(url, {
		...options,
		method: 'POST',
		body: body !== undefined ? JSON.stringify(body) : undefined,
	});
	return parseApiResponse<T>(response);
}

export async function apiPut<T>(
	url: string,
	body?: unknown,
	options?: ApiFetchOptions,
): Promise<T> {
	const response = await apiFetch(url, {
		...options,
		method: 'PUT',
		body: body !== undefined ? JSON.stringify(body) : undefined,
	});
	return parseApiResponse<T>(response);
}

export async function apiPatch<T>(
	url: string,
	body?: unknown,
	options?: ApiFetchOptions,
): Promise<T> {
	const response = await apiFetch(url, {
		...options,
		method: 'PATCH',
		body: body !== undefined ? JSON.stringify(body) : undefined,
	});
	return parseApiResponse<T>(response);
}

export async function apiDelete<T>(
	url: string,
	body?: unknown,
	options?: ApiFetchOptions,
): Promise<T> {
	const response = await apiFetch(url, {
		...options,
		method: 'DELETE',
		body: body !== undefined ? JSON.stringify(body) : undefined,
	});
	return parseApiResponse<T>(response);
}
