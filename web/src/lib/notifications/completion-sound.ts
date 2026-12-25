import type {
	CompletionSoundMode,
	CompletionSoundVisibility,
} from '$lib/stores/local-settings.svelte.js';
import { LOCAL_STORAGE_KEYS } from '$lib/utils/local-persistence.js';
import { indexedDbRequest, indexedDbTransactionCompletion } from '$lib/utils/indexed-db.js';
import { canPersistBrowserData } from '$lib/utils/browser-data-lifetime';

const DATABASE_NAME = 'garcon-local-media';
const DATABASE_VERSION = 1;
const STORE_NAME = 'completion-sounds';
const CUSTOM_SOUND_KEY = 'custom';

export const MAX_CUSTOM_COMPLETION_SOUND_BYTES = 10 * 1024 * 1024;
export const CUSTOM_COMPLETION_SOUND_ACCEPT = '.mp3,.wav,.ogg,audio/mpeg,audio/wav,audio/ogg';

const ALLOWED_CUSTOM_SOUND_TYPES = new Set([
	'audio/mpeg',
	'audio/wav',
	'audio/wave',
	'audio/x-wav',
	'audio/ogg',
]);
const ALLOWED_CUSTOM_SOUND_EXTENSIONS = ['.mp3', '.wav', '.ogg'];

export interface CompletionSoundPreferences {
	mode: CompletionSoundMode;
	volume: number;
	visibility: CompletionSoundVisibility;
}

interface StoredCompletionSound {
	blob: Blob;
	name: string;
	type: string;
}

let audioContext: AudioContext | null = null;
const AUDIO_RESUME_TIMEOUT_MS = 500;
let customBuffer: AudioBuffer | null = null;
let customBufferLoading: Promise<AudioBuffer | null> | null = null;

function extensionAllowed(name: string): boolean {
	const lower = name.toLowerCase();
	return ALLOWED_CUSTOM_SOUND_EXTENSIONS.some((extension) => lower.endsWith(extension));
}

export function validateCustomCompletionSound(
	file: Pick<File, 'name' | 'size' | 'type'>,
): string | null {
	if (file.size <= 0) return 'empty';
	if (file.size > MAX_CUSTOM_COMPLETION_SOUND_BYTES) return 'too-large';
	if (file.type && !ALLOWED_CUSTOM_SOUND_TYPES.has(file.type)) return 'unsupported-type';
	if (!file.type && !extensionAllowed(file.name)) return 'unsupported-type';
	return null;
}

function openDatabase(): Promise<IDBDatabase> {
	return new Promise((resolve, reject) => {
		const request = indexedDB.open(DATABASE_NAME, DATABASE_VERSION);
		request.onupgradeneeded = () => {
			if (!request.result.objectStoreNames.contains(STORE_NAME)) {
				request.result.createObjectStore(STORE_NAME);
			}
		};
		request.onsuccess = () => resolve(request.result);
		request.onerror = () => reject(request.error ?? new Error('Could not open sound storage'));
	});
}

async function runStoreRequest<T>(
	mode: IDBTransactionMode,
	operation: (store: IDBObjectStore) => IDBRequest<T>,
): Promise<T> {
	const database = await openDatabase();
	try {
		if (mode === 'readwrite' && !canPersistBrowserData()) throw new Error('Browser session ended');
		const transaction = database.transaction(STORE_NAME, mode);
		const completion = indexedDbTransactionCompletion(transaction);
		const request = operation(transaction.objectStore(STORE_NAME));
		const [result] = await Promise.all([
			indexedDbRequest(request, 'Sound storage request failed'),
			completion,
		]);
		return result;
	} finally {
		database.close();
	}
}

export async function storeCustomCompletionSound(file: File): Promise<void> {
	const validationError = validateCustomCompletionSound(file);
	if (validationError) throw new Error(validationError);
	const decoded = await decodeCustomBlob(file);
	const record: StoredCompletionSound = { blob: file, name: file.name, type: file.type };
	await runStoreRequest('readwrite', (store) => store.put(record, CUSTOM_SOUND_KEY));
	customBuffer = decoded;
	customBufferLoading = null;
}

export async function removeCustomCompletionSound(): Promise<void> {
	await runStoreRequest('readwrite', (store) => store.delete(CUSTOM_SOUND_KEY));
	customBuffer = null;
	customBufferLoading = null;
}

async function readCustomCompletionSound(): Promise<StoredCompletionSound | null> {
	const record = await runStoreRequest<StoredCompletionSound | undefined>('readonly', (store) =>
		store.get(CUSTOM_SOUND_KEY),
	);
	return record ?? null;
}

function getAudioContext(): AudioContext | null {
	if (audioContext) return audioContext;
	if (typeof window === 'undefined' || typeof window.AudioContext !== 'function') return null;
	try {
		audioContext = new window.AudioContext();
		return audioContext;
	} catch {
		return null;
	}
}

export function isCompletionSoundRunning(): boolean {
	return audioContext?.state === 'running';
}

export async function unlockCompletionSound(): Promise<boolean> {
	const context = getAudioContext();
	if (!context) return false;
	if (context.state === 'running') return true;
	let timer: ReturnType<typeof setTimeout> | undefined;
	try {
		return await Promise.race([
			context.resume().then(() => context.state === 'running'),
			new Promise<boolean>((resolve) => {
				timer = setTimeout(() => resolve(false), AUDIO_RESUME_TIMEOUT_MS);
			}),
		]);
	} catch {
		return false;
	} finally {
		clearTimeout(timer);
	}
}

export function installCompletionSoundUnlockListeners(isEnabled: () => boolean): () => void {
	if (typeof window === 'undefined') return () => undefined;
	const removeUnlockListeners = () => {
		window.removeEventListener('pointerdown', unlock, true);
		window.removeEventListener('pointerup', unlock, true);
		document.removeEventListener('keydown', unlock);
	};
	const unlock = async () => {
		if (isEnabled() && (await unlockCompletionSound())) removeUnlockListeners();
	};
	const settingsChanged = (event: StorageEvent) => {
		if (event.key === LOCAL_STORAGE_KEYS.localSettings) {
			customBuffer = null;
			customBufferLoading = null;
		}
	};
	window.addEventListener('pointerdown', unlock, true);
	window.addEventListener('pointerup', unlock, true);
	document.addEventListener('keydown', unlock);
	window.addEventListener('storage', settingsChanged);
	return () => {
		removeUnlockListeners();
		window.removeEventListener('storage', settingsChanged);
	};
}

function playDefaultChime(context: AudioContext, volume: number): void {
	const now = context.currentTime;
	const master = context.createGain();
	master.gain.setValueAtTime(volume, now);
	master.connect(context.destination);

	for (const [index, frequency] of [659.25, 880].entries()) {
		const start = now + index * 0.11;
		const oscillator = context.createOscillator();
		const envelope = context.createGain();
		oscillator.type = 'sine';
		oscillator.frequency.setValueAtTime(frequency, start);
		envelope.gain.setValueAtTime(0.0001, start);
		envelope.gain.exponentialRampToValueAtTime(0.35, start + 0.015);
		envelope.gain.exponentialRampToValueAtTime(0.0001, start + 0.24);
		oscillator.connect(envelope);
		envelope.connect(master);
		oscillator.start(start);
		oscillator.stop(start + 0.25);
	}
}

async function decodeCustomBlob(blob: Blob): Promise<AudioBuffer> {
	const context = getAudioContext();
	if (!context) throw new Error('AudioContext is unavailable');
	return context.decodeAudioData(await blob.arrayBuffer());
}

async function loadCustomBuffer(context: AudioContext): Promise<AudioBuffer | null> {
	if (customBuffer) return customBuffer;
	if (!customBufferLoading) {
		customBufferLoading = (async () => {
			const record = await readCustomCompletionSound();
			if (!record) return null;
			const decoded = await context.decodeAudioData(await record.blob.arrayBuffer());
			customBuffer = decoded;
			return decoded;
		})().finally(() => {
			customBufferLoading = null;
		});
	}
	return customBufferLoading;
}

async function playCustomSound(
	context: AudioContext,
	volume: number,
	signal?: AbortSignal,
): Promise<boolean> {
	const buffer = await loadCustomBuffer(context);
	if (!buffer || signal?.aborted) return false;
	const source = context.createBufferSource();
	const gain = context.createGain();
	source.buffer = buffer;
	gain.gain.setValueAtTime(volume, context.currentTime);
	source.connect(gain);
	gain.connect(context.destination);
	source.start();
	return true;
}

export function shouldPlayCompletionSound(
	preferences: CompletionSoundPreferences,
	visibilityState: DocumentVisibilityState,
	pageFocused: boolean,
	force = false,
): boolean {
	if (force) return true;
	if (preferences.mode === 'off') return false;
	return preferences.visibility !== 'unfocused' || visibilityState !== 'visible' || !pageFocused;
}

export async function playCompletionSound(
	preferences: CompletionSoundPreferences,
	options: { force?: boolean; signal?: AbortSignal } = {},
): Promise<void> {
	const visibilityState = typeof document === 'undefined' ? 'hidden' : document.visibilityState;
	const pageFocused = typeof document === 'undefined' ? false : document.hasFocus();
	if (!shouldPlayCompletionSound(preferences, visibilityState, pageFocused, options.force)) return;

	if (options.force && !(await unlockCompletionSound())) return;
	const context = audioContext;
	if (context?.state !== 'running' || options.signal?.aborted) return;
	const volume = Math.min(1, Math.max(0, preferences.volume));
	if (volume === 0) return;

	try {
		if (preferences.mode === 'custom') {
			try {
				if (await playCustomSound(context, volume, options.signal)) return;
			} catch (error) {
				console.warn('[completion-sound] Custom sound failed; using the default', error);
			}
		}
		if (!options.signal?.aborted) playDefaultChime(context, volume);
	} catch (error) {
		console.warn('[completion-sound] Playback failed', error);
	}
}
