// Runs one long-lived `pi --mode rpc` process per session. Turns end on `agent_settled`;
// `agent_end` can be followed by retries or queued continuations.

import crypto from 'node:crypto';
import { mkdir } from 'node:fs/promises';
import path from 'node:path';
import {
  ErrorMessage,
  type ChatMessage,
} from '@garcon/contract/chat-types';
import { isArtificialNativePath } from '@garcon/server-agent-common/chats/artificial-native-path';
import {
  runtimeRows,
  type AgentRuntimeEvent,
} from '@garcon/server-agent-common/execution/runtime-events';
import { errorMessage } from '@garcon/server-agent-common/lib/errors';
import { IdleSessionPurger } from '@garcon/server-agent-common/shared/idle-session-purger';
import type {
  AgentLogger,
  AgentSteerResult,
} from '@garcon/server-agent-interface';
import type { RuntimeSteerRequest as AgentSteerRequest, RuntimeSteerTarget as AgentSteerTarget } from '@garcon/server-agent-common/execution/runtime-events';
import { AgentIntegrationError } from '@garcon/server-agent-interface';
import type { PiConfig } from '../../config.js';
import {
  buildPiCliEnv,
  buildPiRpcSpawnCommand,
  mapThinkingMode,
  pipePiStderr,
  requireExplicitPiModel,
} from './pi-cli.js';
import {
  PiRpcClient,
  PiRpcCommandError,
  PiRpcTransportError,
  type PiRpcResponse,
} from './pi-rpc-client.js';
import {
  classifyPiSteerRejection,
  piInputDisposition,
  piCompactionMessage,
  preparePiRpcPrompt,
  rejectedPiSteer,
  resolvePiThinkingLevel,
  type PreparedPiRpcPrompt,
} from './pi-rpc-protocol.js';
import {
  assertPiExecutionOpen,
  markPiExecutionStarted,
  type PiResumeRequest,
  type PiStartedSession,
  type PiStartRequest,
} from './runtime-types.js';
import { canonicalExistingPiSessionPath, findPiSessionFileBySessionId } from './pi-session-paths.js';
import { convertPiMessage, piFinalResponse } from './message-converter.js';
import { terminatePiProcess } from './pi-process-lifecycle.js';
import type {
  CapturedPiSteerTarget,
  PiActiveTurn,
  PiPromptDispatch,
  PiRetireOptions,
  PiRpcSession,
} from './pi-rpc-session-state.js';

export interface PiModelReader {
  getModels(): Promise<Array<{ value: string; label: string; supportsImages?: boolean }>>;
}

const READY_TIMEOUT_MS = 60_000;
const STEER_RESPONSE_TIMEOUT_MS = 15_000;

function assertPiSessionLive(session: PiRpcSession): void {
  if (session.state === 'retiring' || !session.client || !session.process || session.process.exitCode != null) {
    throw new AgentIntegrationError('PROVIDER_FAILURE', 'Pi session retired during startup', false);
  }
}

export class PiRpcRuntime {
  readonly #config: PiConfig;
  readonly #logger: AgentLogger;
  readonly #models: PiModelReader;
  readonly #sessions = new Map<string, PiRpcSession>();
  readonly #liveSessions = new Set<PiRpcSession>();
  readonly #launchingSessionIds = new Set<string>();
  readonly #steerTargets = new WeakMap<AgentSteerTarget, CapturedPiSteerTarget>();
  #shuttingDown = false;
  readonly #idlePurger: IdleSessionPurger<PiRpcSession>;

  constructor(options: {
    readonly config: PiConfig;
    readonly logger: AgentLogger;
    readonly models: PiModelReader;
    readonly idlePurgeTiming?: {
      readonly intervalMs?: number;
      readonly maxIdleMs?: number;
    };
  }) {
    this.#config = options.config;
    this.#logger = options.logger;
    this.#models = options.models;
    this.#idlePurger = new IdleSessionPurger<PiRpcSession>(
      {
        sessions: () => this.#sessions.entries(),
        isRunning: (session) =>
          session.turn !== null || session.state === 'starting' || session.state === 'retiring',
        lastActivityAt: (session) => session.lastActivityAt,
        purge: (_id, session) => {
          this.#retireInBackground(session, 'idle purge');
        },
      },
      options.idlePurgeTiming,
    );
  }

  async getModels(): Promise<Array<{ value: string; label: string; supportsImages?: boolean }>> {
    return this.#models.getModels();
  }

  async startSession(request: PiStartRequest): Promise<PiStartedSession> {
    assertPiExecutionOpen(request);
    this.#assertAcceptingOperations();
    const prompt = preparePiRpcPrompt(request);
    let session: PiRpcSession | null = null;
    try {
      session = await this.#spawnSession(request, null);
      assertPiExecutionOpen(request);
      this.#assertAcceptingOperations();
      assertPiSessionLive(session);
      this.#sessions.set(session.id, session);
      const started = { agentSessionId: session.id, nativePath: session.nativePath };
      request.onSessionActivated?.(started);
      const dispatch = await this.#dispatchPrompt(session, request, prompt);
      // Initial session identity must bind before an unbounded prompt preflight can wedge.
      void dispatch.accepted.catch(() => undefined);
      return started;
    } catch (error) {
      if (session) {
        await this.#retireAndLog(session, 'initial turn failed', {
          turnOutcome: session.turn?.completion === 'pending' ? 'failed' : 'preserve',
          failureMessage: errorMessage(error),
        });
      }
      throw error;
    }
  }

  async runTurn(request: PiResumeRequest): Promise<void> {
    assertPiExecutionOpen(request);
    this.#assertAcceptingOperations();
    const prompt = preparePiRpcPrompt(request);
    if (this.#launchingSessionIds.has(request.agentSessionId)) {
      throw new Error(`Session ${request.agentSessionId} is already starting a turn`);
    }
    this.#launchingSessionIds.add(request.agentSessionId);

    let session: PiRpcSession | null = null;
    let spawned = false;
    try {
      const existing = this.#sessions.get(request.agentSessionId);
      if (existing?.state === 'retiring') await existing.exitPromise;
      const current = this.#sessions.get(request.agentSessionId);
      if (current?.turn || current?.state === 'starting' || current?.state === 'prompting') {
        throw new Error(`Session ${request.agentSessionId} is already running`);
      }

      const requestedModel = requireExplicitPiModel(request.model);
      const requestedThinking = mapThinkingMode(request.thinkingMode);
      const currentPathExists = current?.nativePath
        ? await canonicalExistingPiSessionPath(current.nativePath) !== null
        : false;
      // Handled-only sessions remain in memory until Pi records conversation.
      const reusable = Boolean(
        current
        && current.state === 'idle'
        && current.process
        && !current.process.killed
        && current.client
        && !current.nativeRunOpen
        && current.model === requestedModel
        && current.thinking === requestedThinking
        && (currentPathExists || !current.conversationObserved),
      );

      if (reusable) {
        session = current!;
      } else {
        if (current) await this.#retire(current, 'model, thinking, or session-file drift');
        const nativePath = await this.#resolveResumePath(request);
        session = await this.#spawnSession(request, {
          agentSessionId: request.agentSessionId,
          nativePath,
        });
        spawned = true;
      }

      assertPiExecutionOpen(request);
      this.#assertAcceptingOperations();
      if (spawned) this.#sessions.set(request.agentSessionId, session);
      session.chatId = request.chatId;
      session.lastActivityAt = Date.now();
      const dispatch = await this.#dispatchPrompt(session, request, prompt);
      this.#launchingSessionIds.delete(request.agentSessionId);
      await dispatch.accepted;
      await dispatch.settle;
    } catch (error) {
      if (session && (spawned || session.turn?.completion === 'pending')) {
        await this.#retireAndLog(session, 'turn launch failed', {
          turnOutcome: session.turn?.completion === 'pending' ? 'failed' : 'preserve',
          failureMessage: errorMessage(error),
        });
      }
      throw error;
    } finally {
      this.#launchingSessionIds.delete(request.agentSessionId);
    }
  }

  // Kills the process because RPC abort can restart a queued steering message as a new run.
  abort(agentSessionId: string): boolean {
    const session = this.#sessions.get(agentSessionId);
    if (!session?.turn || session.state === 'retiring' || !session.process) return false;
    const turn = session.turn;
    turn.stopRequested = true;
    session.lastActivityAt = Date.now();
    this.#completeTurn(session, turn, 'stopped');
    this.#retireInBackground(session, 'stop requested');
    return true;
  }

  isRunning(agentSessionId: string): boolean {
    return this.#sessions.get(agentSessionId)?.turn != null;
  }

  getRunningSessions(): Array<{ id: string; startedAt: string; status: string }> {
    return Array.from(this.#sessions.values())
      .filter((session) => session.turn !== null)
      .map((session) => ({
        id: session.id,
        startedAt: new Date(session.startTime).toISOString(),
        status: 'running',
      }));
  }

  captureSteerTarget(agentSessionId: string): AgentSteerTarget | null {
    if (this.#shuttingDown) return null;
    const session = this.#sessions.get(agentSessionId);
    const turn = session?.turn;
    if (
      !session
      || !turn
      || session.state !== 'active'
      || turn.stopRequested
      || turn.settleObserved
      || session.pendingFinish !== null
      || !session.process
      || session.process.killed
      || !session.client
    ) return null;
    const target = Object.freeze({});
    this.#steerTargets.set(target, { session, generation: session.generation, turn });
    return target;
  }

  async steer(request: AgentSteerRequest): Promise<AgentSteerResult> {
    // Rejects command syntax because Pi expands slash-prefixed steering before enqueue.
    if (request.input.trimStart().startsWith('/')) {
      return rejectedPiSteer(
        'invalid-input',
        'Pi interprets leading-/ steering text as a command; rephrase without the slash',
      );
    }
    const captured = request.target ? this.#steerTargets.get(request.target) : undefined;
    if (!captured) return rejectedPiSteer('no-active-turn', 'No active Pi turn');
    this.#steerTargets.delete(request.target!);

    let rejection = this.#validateSteerTarget(request, captured);
    if (rejection) return rejection;

    captured.session.deliveryReservations += 1;
    try {
      await request.prepareDelivery();
      rejection = this.#validateSteerTarget(request, captured);
      if (rejection) return rejection;

      let acknowledgedOnTarget = false;
      try {
        const response = await captured.session.client!.send(
          { type: 'steer', message: request.input },
          STEER_RESPONSE_TIMEOUT_MS,
          () => {
            acknowledgedOnTarget = this.#validateSteerTarget(request, captured) === null;
          },
        );
        if (piInputDisposition(response, 'steer') === 'handled') {
          return { kind: 'accepted' };
        }
      } catch (error) {
        if (error instanceof PiRpcCommandError) {
          return classifyPiSteerRejection(error);
        }
        if (error instanceof PiRpcTransportError) {
          if (error.writeAttempted) {
            this.#retireInBackground(captured.session, 'steering delivery became uncertain', {
              turnOutcome: 'failed',
              failureMessage: error.message,
            });
          }
          return {
            kind: 'failed',
            outcome: error.writeAttempted ? 'unknown' : 'not-sent',
            message: error.message,
          };
        }
        throw error;
      }

      if (!acknowledgedOnTarget) {
        this.#retireInBackground(captured.session, 'steer missed the run', {
          turnOutcome: 'preserve',
        });
        return {
          kind: 'failed',
          outcome: 'unknown',
          message: 'Pi queued the steering input, but delivery to the target turn is unconfirmed',
        };
      }
      this.#logger.debug('Pi steering accepted', {
        chatId: captured.session.chatId,
        runId: captured.turn.operation.runId,
        sessionId: captured.session.id.slice(0, 8),
      });
      return { kind: 'accepted' };
    } finally {
      captured.session.deliveryReservations -= 1;
      this.#flushPendingFinish(captured.session);
    }
  }

  async releaseSession(chatId: string, agentSessionId: string | null): Promise<void> {
    const sessions = [...this.#liveSessions].filter(
      (session) => session.chatId === chatId && session.id === agentSessionId,
    );
    await Promise.all(sessions.map((session) => this.#retire(session, 'session released', {
      turnOutcome: 'stopped',
    })));
  }

  startPurgeTimer(): void {
    this.#idlePurger.start();
  }

  async shutdown(): Promise<void> {
    this.#shuttingDown = true;
    this.#idlePurger.stop();
    const retirements = Array.from(this.#liveSessions).map((session) => {
      const turn = session.turn;
      if (turn) this.#completeTurn(session, turn, 'shutdown');
      return this.#retire(session, 'server shutdown');
    });
    const results = await Promise.allSettled(retirements);
    this.#sessions.clear();
    const failures = results.flatMap((result) => result.status === 'rejected' ? [result.reason] : []);
    if (failures.length > 0) {
      throw new AggregateError(failures, 'One or more Pi processes did not shut down cleanly');
    }
  }

  #assertAcceptingOperations(): void {
    if (this.#shuttingDown) throw new DOMException('Pi runtime is shutting down', 'AbortError');
  }

  #validateSteerTarget(
    request: AgentSteerRequest,
    captured: CapturedPiSteerTarget,
  ): AgentSteerResult | null {
    const { session, turn } = captured;
    const current = this.#sessions.get(request.agentSessionId);
    if (this.#shuttingDown) {
      return rejectedPiSteer('no-active-turn', 'No active Pi turn');
    }
    if (
      !current
      || current !== session
      || session.chatId !== request.chatId
      || session.state !== 'active'
      || session.turn !== turn
      || session.generation !== captured.generation
      || turn.stopRequested
    ) {
      return rejectedPiSteer('turn-changed', 'The active Pi turn changed');
    }
    if (turn.settleObserved || session.pendingFinish !== null) {
      return rejectedPiSteer('turn-changed', 'The active Pi turn settled before steering');
    }
    return null;
  }

  #flushPendingFinish(session: PiRpcSession): void {
    if (session.deliveryReservations > 0 || !session.pendingFinish) return;
    const finish = session.pendingFinish;
    session.pendingFinish = null;
    finish();
  }

  async #resolveResumePath(request: PiResumeRequest): Promise<string> {
    // Prevents Pi from treating a missing path as a fresh session or a bare id as an
    // interactive confirmation request on the RPC channel.
    if (request.nativePath && !isArtificialNativePath(request.nativePath)) {
      const nativePath = await canonicalExistingPiSessionPath(request.nativePath);
      if (nativePath) return nativePath;
    }
    const found = await findPiSessionFileBySessionId(
      request.agentSessionId,
      request.projectPath,
      this.#config,
    );
    if (found) {
      const nativePath = await canonicalExistingPiSessionPath(found);
      if (nativePath) return nativePath;
    }
    throw new AgentIntegrationError(
      'PROVIDER_FAILURE',
      `Pi session file for ${request.agentSessionId} could not be resolved`,
      false,
    );
  }

  async #spawnSession(
    request: PiStartRequest | PiResumeRequest,
    resume: { agentSessionId: string; nativePath: string } | null,
  ): Promise<PiRpcSession> {
    this.#assertAcceptingOperations();
    const model = requireExplicitPiModel(request.model);
    const thinking = mapThinkingMode(request.thinkingMode);
    const proc = Bun.spawn(buildPiRpcSpawnCommand({
      config: this.#config,
      model,
      thinking,
      permissionMode: request.permissionMode,
      resumePath: resume?.nativePath ?? null,
    }), {
      cwd: request.projectPath,
      env: buildPiCliEnv(request.envOverrides),
      stdin: 'pipe',
      stdout: 'pipe',
      stderr: 'pipe',
    });

    const now = Date.now();
    const session: PiRpcSession = {
      generation: 0,
      state: 'starting',
      id: resume?.agentSessionId ?? `pending-${crypto.randomUUID()}`,
      chatId: request.chatId,
      nativePath: resume?.nativePath ?? null,
      model,
      thinking,
      process: proc,
      client: null,
      turn: null,
      nativeRunOpen: false,
      conversationObserved: resume !== null,
      deliveryReservations: 0,
      pendingFinish: null,
      startTime: now,
      lastActivityAt: now,
      exitPromise: null,
    };
    this.#liveSessions.add(session);

    const generation = session.generation;
    const client = new PiRpcClient(proc, {
      onEvent: (event) => {
        try {
          this.#routeEvent(session, generation, event);
        } catch (error) {
          this.#logger.warn('Pi RPC event handling failed', {
            sessionId: session.id,
            eventType: typeof event.type === 'string' ? event.type : 'unknown',
            error: errorMessage(error),
          });
        }
      },
      onMalformed: () => this.#logger.warn('Pi emitted malformed RPC JSON', {
        sessionId: session.id,
      }),
    });
    session.client = client;
    void pipePiStderr(this.#logger, session.id, proc);
    void client.exited
      .then((code) => this.#handleExit(session, generation, code))
      .catch((error) => {
        this.#logger.error('Pi process exit handling failed', {
          sessionId: session.id,
          error: errorMessage(error),
        });
      });

    try {
      await this.#completeHandshake(session, client, request, resume);
    } catch (error) {
      await this.#retireAndLog(session, 'readiness handshake failed');
      throw error instanceof AgentIntegrationError
        ? error
        : new AgentIntegrationError(
          'PROVIDER_FAILURE',
          error instanceof Error ? error.message : String(error),
          false,
        );
    }
    return session;
  }

  async #completeHandshake(
    session: PiRpcSession,
    client: PiRpcClient,
    request: PiStartRequest | PiResumeRequest,
    resume: { agentSessionId: string; nativePath: string } | null,
  ): Promise<void> {
    const open = () => {
      assertPiExecutionOpen(request);
      this.#assertAcceptingOperations();
      assertPiSessionLive(session);
    };
    open();
    await client.send({ type: 'set_steering_mode', mode: 'all' }, READY_TIMEOUT_MS);
    open();
    const state = await client.send({ type: 'get_state' }, READY_TIMEOUT_MS);
    open();
    const data = state.data ?? {};
    const sessionId = typeof data.sessionId === 'string' ? data.sessionId : '';
    const sessionFile = typeof data.sessionFile === 'string' ? data.sessionFile : '';
    if (!sessionId || !sessionFile) {
      throw new Error('Pi readiness handshake returned no session identity');
    }

    if (resume) {
      if (sessionId !== resume.agentSessionId) {
        throw new Error(
          `Pi resumed session ${sessionId} instead of ${resume.agentSessionId}`,
        );
      }
      const canonicalSessionFile = await canonicalExistingPiSessionPath(sessionFile);
      open();
      if (!canonicalSessionFile || canonicalSessionFile !== resume.nativePath) {
        throw new Error(
          `Pi resumed session file ${sessionFile} instead of ${resume.nativePath}`,
        );
      }
    } else if (!path.isAbsolute(sessionFile)) {
      throw new Error(`Pi readiness handshake returned a relative session file: ${sessionFile}`);
    }

    // --model is a pattern; verify what actually resolved.
    const model = data.model && typeof data.model === 'object'
      ? data.model as Record<string, unknown>
      : null;
    const resolvedModel = model
      && typeof model.provider === 'string'
      && typeof model.id === 'string'
      ? `${model.provider}/${model.id}`
      : '';
    if (resolvedModel !== session.model) {
      throw new Error(`Pi resolved model ${resolvedModel || 'unknown'} instead of ${session.model}`);
    }
    const expectedThinking = mapThinkingMode(request.thinkingMode);
    const effectiveThinking = expectedThinking && model
      ? resolvePiThinkingLevel(model, expectedThinking)
      : expectedThinking;
    if (effectiveThinking && data.thinkingLevel !== effectiveThinking) {
      throw new Error(
        `Pi thinking level is ${String(data.thinkingLevel)} instead of ${effectiveThinking}`,
      );
    }
    if (!resume) {
      const nativePath = path.normalize(sessionFile);
      // Pi defers directory creation until the first write, after Garcon binds the session.
      try {
        await mkdir(path.dirname(nativePath), { recursive: true });
      } catch (error) {
        throw new Error(`Pi could not prepare its session directory: ${errorMessage(error)}`);
      }
      open();
      session.id = sessionId;
      session.nativePath = nativePath;
    }
    session.state = 'idle';
  }

  async #dispatchPrompt(
    session: PiRpcSession,
    request: PiStartRequest | PiResumeRequest,
    prompt: PreparedPiRpcPrompt,
  ): Promise<PiPromptDispatch> {
    const client = session.client;
    if (!client) throw new Error('Pi session has no RPC client');
    let resolveSettle!: () => void;
    const settle = new Promise<void>((resolve) => {
      resolveSettle = resolve;
    });
    const turn: PiActiveTurn = {
      operation: request.operation,
      bound: false,
      stopRequested: false,
      settleObserved: false,
      postSettleRunObserved: false,
      completion: 'pending',
      failureMessage: null,
      steeringQueue: [],
      followUpQueue: [],
      settle: resolveSettle,
    };
    assertPiExecutionOpen(request);
    if (request.executionAdmission) await markPiExecutionStarted(request);
    session.turn = turn;
    session.state = 'prompting';
    session.startTime = Date.now();
    session.lastActivityAt = session.startTime;
    const generation = session.generation;
    const response = client.sendUnbounded({
      type: 'prompt',
      message: prompt.message,
      ...(prompt.images.length > 0 ? { images: prompt.images } : {}),
    }, (accepted) => {
      if (session.generation !== generation || turn.completion !== 'pending') return;
      this.#acceptPrompt(session, turn, accepted);
    });
    return {
      accepted: this.#awaitPromptAcceptance(session, turn, response),
      settle,
    };
  }

  async #awaitPromptAcceptance(
    session: PiRpcSession,
    turn: PiActiveTurn,
    response: Promise<unknown>,
  ): Promise<void> {
    try {
      await response;
    } catch (error) {
      if (turn.completion === 'stopped') return;
      if (turn.completion === 'shutdown') {
        throw new DOMException('Pi turn stopped during shutdown', 'AbortError');
      }
      if (turn.completion === 'failed') {
        throw new AgentIntegrationError(
          'PROVIDER_FAILURE',
          turn.failureMessage ?? errorMessage(error),
          false,
        );
      }
      const message = errorMessage(error);
      this.#completeTurn(session, turn, 'failed', `Pi rejected the turn: ${message}`);
      this.#retireInBackground(session, 'prompt rejected');
      throw new AgentIntegrationError('PROVIDER_FAILURE', message, false);
    }
  }

  #acceptPrompt(session: PiRpcSession, turn: PiActiveTurn, response: PiRpcResponse): void {
    try {
      const disposition = piInputDisposition(response, 'prompt');
      if (disposition === 'queued' || (disposition === 'started' && session.nativeRunOpen)) {
        throw new PiRpcTransportError('Pi accepted a prompt into an unexpected native run', true);
      }
      if (disposition === 'handled' && !session.nativeRunOpen) {
        this.#finishSettle(session);
        return;
      }
      turn.bound = true;
      session.state = 'active';
    } catch (error) {
      this.#completeTurn(session, turn, 'failed', errorMessage(error));
      this.#retireInBackground(session, 'invalid prompt acceptance');
      throw error;
    }
    this.#publishTurnEvent(session, turn, { type: 'steerable' });
  }

  #routeEvent(session: PiRpcSession, generation: number, event: Record<string, unknown>): void {
    if (session.generation !== generation || session.state === 'retiring') return;
    const timestamp = new Date().toISOString();
    const type = event.type;

    if (type === 'agent_start') {
      session.nativeRunOpen = true;
      if (session.turn?.settleObserved) session.turn.postSettleRunObserved = true;
      if (!session.turn) this.#retireInBackground(session, 'unowned extension run');
      return;
    }

    if (type === 'queue_update') {
      const turn = session.turn;
      const { steering, followUp } = event;
      if (!turn) {
        if ([steering, followUp].some((queue) => Array.isArray(queue) && queue.length > 0)) {
          this.#retireInBackground(session, 'unowned queued input');
        }
        return;
      }
      if (Array.isArray(steering) && steering.every((input) => typeof input === 'string')) {
        turn.steeringQueue = [...steering];
      }
      if (Array.isArray(followUp) && followUp.every((input) => typeof input === 'string')) {
        turn.followUpQueue = [...followUp];
      }
      return;
    }

    if (type === 'extension_ui_request') {
      this.#logger.warn('Pi extension requested unsupported RPC UI', {
        sessionId: session.id,
        method: typeof event.method === 'string' ? event.method : 'unknown',
      });
      return;
    }

    if (type === 'compaction_end') {
      const turn = session.turn;
      if (!turn || turn.settleObserved) return;
      const message = piCompactionMessage(event, timestamp);
      if (message) this.#publishMessages(session, turn, [message]);
      return;
    }

    if (type === 'message_end') {
      const turn = session.turn;
      if (!turn) {
        this.#logger.warn('Ignoring Pi message without an active turn', {
          sessionId: session.id,
        });
        return;
      }
      // A reserved steer acknowledgement does not extend the settled run's publication window.
      if (turn.settleObserved) return;
      const message = event.message as unknown;
      const role = message && typeof message === 'object'
        ? (message as Record<string, unknown>).role
        : null;
      if (role === 'user' || role === 'assistant') session.conversationObserved = true;
      if (role === 'assistant') {
        turn.finalResponse = piFinalResponse(message);
        turn.failureMessage = null;
      }
      if (role === 'user') return;
      const messages = convertPiMessage(message, { includeUser: false });
      if (messages.length > 0) this.#publishMessages(session, turn, messages);

      const stopReason = message && typeof message === 'object'
        ? (message as Record<string, unknown>).stopReason
        : null;
      if (stopReason === 'error' || stopReason === 'aborted') {
        const errorMessage = message && typeof message === 'object'
          ? (message as Record<string, unknown>).errorMessage
          : null;
        turn.failureMessage = typeof errorMessage === 'string' ? errorMessage : `Pi turn ${stopReason}.`;
        this.#publishMessages(session, turn, [new ErrorMessage(timestamp, turn.failureMessage)]);
      }
      return;
    }

    if (type === 'agent_settled') {
      session.nativeRunOpen = false;
      // Preflight extension runs can settle before the prompted run is accepted.
      if (session.turn?.bound && !session.turn.settleObserved) this.#handleSettle(session);
      return;
    }

    // Ignores per-run and streaming events that do not change Garcon's rendered contract.
  }

  #handleSettle(session: PiRpcSession): void {
    const turn = session.turn;
    if (!turn) return;
    turn.settleObserved = true;
    session.lastActivityAt = Date.now();
    if (session.deliveryReservations > 0) {
      session.pendingFinish = () => this.#finishSettle(session);
      return;
    }
    this.#finishSettle(session);
  }

  #finishSettle(session: PiRpcSession): void {
    const turn = session.turn;
    if (!turn) return;
    const shouldRetire = turn.steeringQueue.length > 0
      || turn.followUpQueue.length > 0
      || turn.postSettleRunObserved
      || session.nativeRunOpen;
    this.#completeTurn(session, turn, turn.failureMessage ? 'failed' : 'finished', turn.failureMessage ?? undefined);
    if (shouldRetire) {
      this.#retireInBackground(session, 'input remained uncertain at settle');
    }
  }

  #handleExit(session: PiRpcSession, generation: number, code: number): void {
    if (session.generation !== generation) return;
    const turn = session.turn;
    session.process = null;
    session.client = null;
    session.state = 'retiring';
    session.lastActivityAt = Date.now();
    this.#liveSessions.delete(session);
    if (this.#sessions.get(session.id) === session) this.#sessions.delete(session.id);
    if (turn && turn.completion === 'pending') {
      this.#completeTurn(
        session,
        turn,
        'failed',
        `Pi process exited before completion (code ${code})`,
      );
    }
  }

  #completeTurn(
    session: PiRpcSession,
    turn: PiActiveTurn,
    outcome: Exclude<PiActiveTurn['completion'], 'pending'>,
    failureMessage?: string,
  ): void {
    if (turn.completion !== 'pending') return;
    turn.completion = outcome;
    turn.failureMessage = failureMessage ?? null;
    if (session.turn === turn) session.turn = null;
    session.pendingFinish = null;
    session.lastActivityAt = Date.now();
    if (outcome === 'finished') {
      this.#publishTurnEvent(session, turn, {
        type: 'run-ended',
        runId: turn.operation.runId,
        outcome: 'finished',
        ...(turn.finalResponse ? { finalResponse: turn.finalResponse } : {}),
      });
    } else if (outcome === 'stopped') {
      this.#publishTurnEvent(session, turn, {
        type: 'run-ended',
        runId: turn.operation.runId,
        outcome: 'finished',
      });
    } else if (outcome === 'failed') {
      this.#publishTurnEvent(session, turn, {
        type: 'run-ended',
        runId: turn.operation.runId,
        outcome: 'failed',
        error: {
          code: 'PROVIDER_FAILURE',
          message: failureMessage ?? 'Pi turn failed before completion',
        },
      });
    }
    turn.settle();
    if (session.state !== 'retiring' && session.process && session.client) {
      session.state = 'idle';
    }
  }

  #publishMessages(
    session: PiRpcSession,
    turn: PiActiveTurn,
    messages: ChatMessage[],
  ): void {
    this.#publishTurnEvent(session, turn, {
      type: 'rows',
      rows: runtimeRows(messages),
    });
  }

  #publishTurnEvent(
    session: PiRpcSession,
    turn: PiActiveTurn,
    event: AgentRuntimeEvent,
  ): void {
    try {
      turn.operation.publish(event);
    } catch (error) {
      this.#logger.warn('Pi publisher rejected an event', {
        sessionId: session.id,
        eventType: event.type,
        error: errorMessage(error),
      });
    }
  }

  #retire(
    session: PiRpcSession,
    reason: string,
    options: PiRetireOptions = {},
  ): Promise<void> {
    if (session.state === 'retiring' && session.exitPromise) return session.exitPromise;
    session.state = 'retiring';
    session.generation += 1;
    const turn = session.turn;
    if (turn && options.turnOutcome && options.turnOutcome !== 'preserve') {
      this.#completeTurn(
        session,
        turn,
        options.turnOutcome,
        options.failureMessage,
      );
    }
    const client = session.client;
    const proc = session.process;
    client?.dispose(reason);
    const exitPromise = (async () => {
      if (proc) {
        await terminatePiProcess(proc);
      }
      if (session.process === proc) {
        session.process = null;
        session.client = null;
      }
      this.#liveSessions.delete(session);
      if (this.#sessions.get(session.id) === session) this.#sessions.delete(session.id);
    })();
    session.exitPromise = exitPromise;
    this.#logger.debug('Pi session retired', {
      sessionId: session.id.slice(0, 8),
      reason,
    });
    return exitPromise;
  }

  async #retireAndLog(
    session: PiRpcSession,
    reason: string,
    options?: PiRetireOptions,
  ): Promise<void> {
    try {
      await this.#retire(session, reason, options);
    } catch (error) {
      this.#logger.error('Pi session retirement failed', {
        sessionId: session.id.slice(0, 8),
        reason,
        error: errorMessage(error),
      });
    }
  }

  #retireInBackground(
    session: PiRpcSession,
    reason: string,
    options?: PiRetireOptions,
  ): void {
    void this.#retire(session, reason, options).catch((error) => {
      this.#logger.error('Pi session retirement failed', {
        sessionId: session.id.slice(0, 8),
        reason,
        error: errorMessage(error),
      });
    });
  }

}
