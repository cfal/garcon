import type { HandoffPermissionReviews } from './handoff-permission-review.js';
import {
	createQueuedInput,
	forkRunChat,
	selfHandoffRunChat,
	runChat,
	steerChat,
	steerQueuedEntry,
	startChat,
	type StartChatParams,
} from '$lib/api/chats.js';
import type { SelfHandoffRunCommandRequest } from '$shared/self-handoff-contracts';
import type {
	AgentRunCommandRequest,
	AgentTurnCommandResponse,
	ForkRunCommandRequest,
	ForkRunCommandResponse,
	QueueEntryCommandResponse,
	QueueEntryCreateCommandRequest,
	SteerCommandRequest,
	SteerCommandResponse,
	QueuedSteerCommandResponse,
	QueueEntrySteerCommandRequest,
	QueueEntrySteerCommandResponse,
	QueuedQueueEntrySteerCommandResponse,
	StartChatCommandResponse,
} from '$shared/chat-command-contracts';
import type { ChatListEntry } from '$shared/chat-list';
import { createClientCommandId } from './client-command-id.js';
import { submitIdempotentCommand } from './idempotent-command.js';

export interface PreparedAcceptedInput<T> {
	clientRequestId: string;
	clientMessageId?: string;
	submit(): Promise<T>;
}

export interface PreparedForkInput extends PreparedAcceptedInput<ForkRunCommandResponse> {
	clientMessageId: string;
	submitWithHandoffFork(): Promise<ForkRunCommandResponse>;
}

type InputFactory<T> = T | (() => T);

export interface AcceptedInputTransport {
	start(request: StartChatParams): Promise<StartChatCommandResponse & { chat: ChatListEntry }>;
	run(request: AgentRunCommandRequest): Promise<AgentTurnCommandResponse>;
	fork(request: ForkRunCommandRequest): Promise<ForkRunCommandResponse>;
	selfHandoff(request: SelfHandoffRunCommandRequest): Promise<ForkRunCommandResponse>;
	enqueue(request: QueueEntryCreateCommandRequest): Promise<QueueEntryCommandResponse>;
	steer(request: SteerCommandRequest): Promise<SteerCommandResponse | QueuedSteerCommandResponse>;
	steerQueuedEntry(
		request: QueueEntrySteerCommandRequest,
	): Promise<QueueEntrySteerCommandResponse | QueuedQueueEntrySteerCommandResponse>;
}

const defaultTransport: AcceptedInputTransport = {
	start: startChat,
	run: runChat,
	fork: forkRunChat,
	selfHandoff: selfHandoffRunChat,
	enqueue: createQueuedInput,
	steer: steerChat,
	steerQueuedEntry,
};

export class AcceptedInputSubmissionService {
	constructor(
		private readonly transport: AcceptedInputTransport = defaultTransport,
		private readonly createId: () => string = createClientCommandId,
		private readonly reviews?: HandoffPermissionReviews,
	) {}

	start(input: InputFactory<Omit<StartChatParams, 'clientRequestId' | 'clientMessageId'>>) {
		return this.#messageSubmission(input, (request) => this.transport.start(request));
	}

	run(
		input: Omit<AgentRunCommandRequest, 'clientRequestId' | 'clientMessageId'>,
		intent?: 'planExit',
	) {
		const reviews = this.reviews;
		if (reviews && (input.handoff || intent)) {
			const request = {
				...input,
				clientRequestId: this.createId(),
				clientMessageId: this.createId(),
			};
			return this.#reviewedSubmission(request, () =>
				reviews.review(
					request,
					(next) => submitIdempotentCommand(() => this.transport.run(next)),
					intent === 'planExit',
				),
			);
		}
		return this.#messageSubmission(input, (request) => this.transport.run(request));
	}

	fork(
		input: Omit<ForkRunCommandRequest, 'clientRequestId' | 'clientMessageId'>,
	): PreparedForkInput {
		const clientRequestId = this.createId();
		const clientMessageId = this.createId();
		const request = { ...input, clientRequestId, clientMessageId };
		const handoffRequest = { ...request, allowHandoffFork: true };
		return {
			clientRequestId,
			clientMessageId,
			submit: () => submitIdempotentCommand(() => this.transport.fork(request)),
			submitWithHandoffFork: () =>
				submitIdempotentCommand(() => this.transport.fork(handoffRequest)),
		};
	}

	selfHandoff(input: Omit<SelfHandoffRunCommandRequest, 'clientRequestId' | 'clientMessageId'>) {
		return this.#messageSubmission(input, (request) => this.transport.selfHandoff(request));
	}

	enqueue(input: Omit<QueueEntryCreateCommandRequest, 'clientRequestId' | 'clientMessageId'>) {
		const reviews = this.reviews;
		if (reviews && input.handoff) {
			const request = {
				...input,
				clientRequestId: this.createId(),
				clientMessageId: this.createId(),
			};
			return this.#reviewedSubmission(request, () =>
				reviews.review(request, (next) =>
					submitIdempotentCommand(() => this.transport.enqueue(next)),
				),
			);
		}
		return this.#messageSubmission(input, (request) => this.transport.enqueue(request));
	}

	steer(input: Omit<SteerCommandRequest, 'clientRequestId' | 'clientMessageId'>) {
		return this.#messageSubmission(input, (request) => this.transport.steer(request));
	}

	steerQueuedEntry(input: Omit<QueueEntrySteerCommandRequest, 'clientRequestId'>) {
		const request = { ...input, clientRequestId: this.createId() };
		return this.#prepared(request, () => this.transport.steerQueuedEntry(request));
	}

	#reviewedSubmission<R>(
		{ clientRequestId, clientMessageId }: { clientRequestId: string; clientMessageId: string },
		submit: () => Promise<R>,
	) {
		let result: Promise<R> | undefined;
		return { clientRequestId, clientMessageId, submit: () => (result ??= submit()) };
	}

	#messageSubmission<T extends object, R>(
		input: InputFactory<T>,
		submit: (request: T & { clientRequestId: string; clientMessageId: string }) => Promise<R>,
	): PreparedAcceptedInput<R> & { clientMessageId: string } {
		const clientRequestId = this.createId();
		const clientMessageId = this.createId();
		let request: (T & { clientRequestId: string; clientMessageId: string }) | undefined;
		return {
			clientRequestId,
			clientMessageId,
			submit: () =>
				submitIdempotentCommand(() => {
					request ??= {
						...(typeof input === 'function' ? input() : input),
						clientRequestId,
						clientMessageId,
					};
					return submit(request);
				}),
		};
	}

	#prepared<T extends { clientRequestId: string; clientMessageId?: string }, R>(
		request: T,
		submit: () => Promise<R>,
	): PreparedAcceptedInput<R> & Pick<T, 'clientMessageId'> {
		return {
			clientRequestId: request.clientRequestId,
			...(request.clientMessageId ? { clientMessageId: request.clientMessageId } : {}),
			submit: () => submitIdempotentCommand(submit),
		};
	}
}
