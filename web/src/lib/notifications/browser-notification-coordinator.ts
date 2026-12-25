import { createRandomId } from '$lib/utils/random-id.js';

export const BROWSER_NOTIFICATION_CHANNEL = 'garcon-browser-notifications';
export const COMPLETION_SOUND_CHANNEL = 'garcon-completion-sound';
const FOCUS_PROBE_MS = 75;

interface PeerReply {
	readonly type: 'reply';
	readonly requestId: string;
	readonly peerId: string;
	readonly focused: boolean;
	readonly seen: boolean;
	readonly eligible: boolean;
	readonly contending: boolean;
}

interface FocusProbeMessage {
	readonly type: 'probe';
	readonly peerId: string;
	readonly requestId: string;
	readonly tag: string;
}

interface SeenMessage {
	readonly type: 'seen';
	readonly tag: string;
}

interface ProbeResult {
	suppressed: boolean;
	lowerContender: boolean;
}

interface Probe extends ProbeResult {
	readonly tag: string;
	finish(): void;
}

export class BrowserNotificationCoordinator {
	readonly #peerId = createRandomId();
	readonly #channel: BroadcastChannel | null;
	readonly #seen = new Set<string>();
	readonly #probes = new Map<string, Probe>();
	#destroyed = false;

	constructor(
		private readonly channel: string,
		private readonly deps: { isFocused(): boolean; eligible(): boolean },
	) {
		try {
			this.#channel = new BroadcastChannel(this.channel);
			this.#channel.onmessage = (event: MessageEvent) => this.#receive(event.data);
		} catch {
			this.#channel = null;
		}
	}

	#receive(value: unknown): void {
		if (this.#destroyed || !value || typeof value !== 'object') return;
		const message = value as Record<string, unknown>;
		if (message.type === 'seen' && typeof message.tag === 'string') {
			this.#remember(message.tag);
			return;
		}
		if (typeof message.requestId !== 'string') return;
		if (message.type === 'probe' && typeof message.tag === 'string') {
			const eligible = this.deps.eligible();
			let contending = false;
			for (const probe of this.#probes.values()) {
				if (probe.tag !== message.tag) continue;
				contending = eligible;
				if (typeof message.peerId === 'string' && message.peerId < this.#peerId)
					probe.lowerContender = true;
			}
			this.#channel?.postMessage({
				type: 'reply',
				requestId: message.requestId,
				peerId: this.#peerId,
				focused: this.deps.isFocused(),
				seen: this.#seen.has(message.tag),
				eligible,
				contending,
			} satisfies PeerReply);
		} else if (
			message.type === 'reply' &&
			typeof message.peerId === 'string' &&
			typeof message.focused === 'boolean' &&
			typeof message.seen === 'boolean' &&
			typeof message.contending === 'boolean'
		) {
			const probe = this.#probes.get(message.requestId);
			if (!probe) return;
			if (message.focused || message.seen) probe.suppressed = true;
			if (message.contending && message.peerId < this.#peerId) probe.lowerContender = true;
		}
	}

	#remember(tag: string): void {
		this.#seen.add(tag);
		while (this.#seen.size > 256) this.#seen.delete(this.#seen.values().next().value!);
	}

	async run(tag: string, deliver: () => void | Promise<void>): Promise<void> {
		const locks = navigator.locks;
		const attempt = async () => {
			if (this.#destroyed || this.#seen.has(tag) || !this.deps.eligible() || this.deps.isFocused())
				return;
			const result = await this.#probe(tag);
			if (
				this.#destroyed ||
				this.#seen.has(tag) ||
				!this.deps.eligible() ||
				this.deps.isFocused() ||
				result.suppressed
			)
				return;
			if (!locks && result.lowerContender) return;
			this.#remember(tag);
			this.#channel?.postMessage({ type: 'seen', tag } satisfies SeenMessage);
			return true;
		};
		const won = locks ? await locks.request(this.channel, attempt) : await attempt();
		if (won && !this.#destroyed) await deliver();
	}

	#probe(tag: string): Promise<ProbeResult> {
		if (!this.#channel) return Promise.resolve({ suppressed: false, lowerContender: false });
		const requestId = createRandomId();
		return new Promise((resolve) => {
			const timer = setTimeout(() => finish(), FOCUS_PROBE_MS);
			const finish = () => {
				clearTimeout(timer);
				this.#probes.delete(requestId);
				resolve(probe);
			};
			const probe = { tag, suppressed: false, lowerContender: false, finish };
			this.#probes.set(requestId, probe);
			this.#channel!.postMessage({
				type: 'probe',
				peerId: this.#peerId,
				requestId,
				tag,
			} satisfies FocusProbeMessage);
		});
	}

	destroy(): void {
		this.#destroyed = true;
		for (const probe of this.#probes.values()) probe.finish();
		this.#channel?.close();
		this.#seen.clear();
	}
}
