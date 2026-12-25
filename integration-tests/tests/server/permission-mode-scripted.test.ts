import { afterAll, afterEach, beforeAll, describe, expect, test } from 'bun:test';
import { rm } from 'node:fs/promises';
import { homedir } from 'node:os';
import { join } from 'node:path';
import type {
  AgentRunCommandRequest,
  StartChatCommandResponse,
} from '../../../contract/chat-command-contracts.js';
import {
  isPermissionMode,
  type PermissionMode,
  PERMISSION_MODE_VALUES,
} from '../../../contract/chat-modes.js';
import type { TransientFeedRow } from '../../../contract/chat-transient-feed.js';
import type { ToolUseChatMessage } from '../../../contract/chat-types.js';
import { isRecord } from '../../../contract/json.js';
import type { PrimaryWsServerMessage } from '../../../contract/ws-protocol.js';
import type {
  AgentRunFailedMessage,
  AgentRunFinishedMessage,
  ChatTransientFeedMutationMessage,
} from '../../../contract/ws-events.js';
import { allSacsScriptedDriverFactories } from '../sacs/drivers.js';
import { messagesOfType } from '../../support/chat-assertions.js';
import { withTimeout } from '../../support/deferred.js';
import { chatCompletionsText, chatCompletionsToolUse } from '../../support/fake-chat-completions-model.js';
import { claudeText, claudeToolUse } from '../../support/fake-claude-model.js';
import { codexAssistantMessage, codexExecCommandCall } from '../../support/fake-codex-model.js';
import { geminiFunctionCall, geminiText } from '../../support/fake-gemini-model.js';
import { GarconApiError, type GarconTestClient } from '../../support/garcon-client.js';
import {
  type IntegrationFixture,
  type IntegrationFixtureOptions,
  withIntegrationFixture,
} from '../../support/integration-fixture.js';
import { LIVE_TURN_TIMEOUT_MS, waitForVisibleResponse } from '../../support/live-agent.js';
import { liveClaudeRunRequest, liveClaudeStartRequest } from '../../support/live-claude.js';
import { liveCodexRunRequest, liveCodexStartRequest } from '../../support/live-codex.js';
import type { ChatRegistrySnapshot } from '../../support/persisted-chat.js';
import {
  ANTIGRAVITY_BINARY,
  scriptedAntigravityRunRequest,
  scriptedAntigravityStartRequest,
  startScriptedAntigravityTestEnvironment,
} from '../../support/scripted-antigravity.js';
import { startScriptedClaudeTestEnvironment } from '../../support/scripted-claude.js';
import { startScriptedCodexTestEnvironment } from '../../support/scripted-codex.js';
import { FX_BINARY } from '../../support/scripted-fx.js';
import {
  scriptedOpenCodeRunRequest,
  scriptedOpenCodeStartRequest,
  startScriptedOpenCodeTestEnvironment,
} from '../../support/scripted-opencode.js';
import { scriptedPiRunRequest, scriptedPiStartRequest, startScriptedPiTestEnvironment } from '../../support/scripted-pi.js';
import { shellQuote } from '../../support/shell-quote.js';

const TEST_TIMEOUT_MS = 180_000;
const EXECUTION_SETTINGS_PATH = '/api/v1/chats/execution-settings';
const ADMISSION_RETRY_MS = 25;
const START_PROMPT = 'Prepare the scripted permission session';
const RUN_PROMPT = 'Run the scripted outside-file command';
const MODES_WITHOUT_PLAN: readonly PermissionMode[] = PERMISSION_MODE_VALUES.filter((mode) => mode !== 'plan');

const PROVIDERS_PENDING_PERMISSION_MODE_FIX = ['codex', 'opencode'] as const;

const TOOLLESS_SCRIPTED_PROVIDERS = [
  'direct-openai-responses-compatible',
  'direct-openai-compatible',
  'direct-anthropic-compatible',
] as const;

type RunningModeChange = 'applies' | 'refuses';
type AfterBlockedCall = 'ends-turn' | 'returns-to-model';
type CommandExpectation = 'ran' | 'protected';

interface TurnInput {
  readonly chatId: string;
  readonly command: string;
  readonly permissionMode?: PermissionMode;
}

interface ScriptedCommand {
  readonly toolId: string;
  readonly command: string;
}

interface StartWitness {
  readonly command: string;
  exists(): Promise<boolean>;
}

interface ScriptedToolCall extends ScriptedCommand {
  readonly startWitness: StartWitness | undefined;
}

interface HeldModelTurn {
  readonly requested: Promise<unknown>;
  release(): void;
}

interface OutsideEffect {
  readonly path: string;
  readonly contents: string;
  readonly command: string;
}

interface ScriptedEnvironment {
  readonly fixtureOptions: IntegrationFixtureOptions;
  startChat(
    client: GarconTestClient,
    input: TurnInput & { readonly projectPath: string; readonly permissionMode: PermissionMode },
  ): Promise<StartChatCommandResponse>;
  runRequest(input: TurnInput): Omit<AgentRunCommandRequest, 'transcriptViewId'>;
  scriptReply(reply: string): void;
  scriptCommand(command: ScriptedCommand): void;
  reset(): void;
  assertSettled(): void;
  dispose(): void | Promise<void>;
}

interface GuardedEnvironmentBase extends ScriptedEnvironment {
  readonly afterBlockedCall: AfterBlockedCall;
  holdCommand(command: ScriptedCommand): HeldModelTurn;
}

interface AskingEnvironment extends GuardedEnvironmentBase {
  readonly protection: 'ask';
  permissionCallId(requestedTool: ToolUseChatMessage): string | undefined;
}

interface SandboxingEnvironment extends GuardedEnvironmentBase {
  readonly protection: 'sandbox';
  startWitness(projectDir: string, toolId: string): StartWitness;
}

type GuardedEnvironment = AskingEnvironment | SandboxingEnvironment;

interface ProviderExpectation {
  readonly id: string;
  readonly permissionModes: readonly PermissionMode[];
  readonly runnable: boolean;
}

interface PermissionModeProvider extends ProviderExpectation {
  readonly runningModeChange: RunningModeChange;
  startEnvironment(): GuardedEnvironment | Promise<GuardedEnvironment>;
}

interface ApprovalFreeProvider extends ProviderExpectation {
  startEnvironment(): ScriptedEnvironment | Promise<ScriptedEnvironment>;
}

interface ProviderCase<Environment, Provider extends ProviderExpectation> {
  readonly name: string;
  readonly fixture: string;
  run(
    provider: Provider,
    environment: Environment,
    fixture: IntegrationFixture,
    effects: OutsideEffects,
  ): Promise<void>;
}

let toolCallSequence = 0;

function marker(label: string): string {
  return `SCRIPTED_PERMISSION_MODE_${label}_${crypto.randomUUID().replaceAll('-', '')}`;
}

function bashToolCallId(requestedTool: ToolUseChatMessage): string | undefined {
  return requestedTool.type === 'bash-tool-use' ? requestedTool.toolId : undefined;
}

function openCodePermissionCallId(requestedTool: ToolUseChatMessage): string | undefined {
  if (requestedTool.type !== 'request-permissions-tool-use') return undefined;
  const providerTool = requestedTool.permissions['tool'];
  return isRecord(providerTool) && typeof providerTool['callID'] === 'string'
    ? providerTool['callID']
    : undefined;
}

function projectStartWitness(projectDir: string, toolId: string): StartWitness {
  const path = join(projectDir, `.garcon-permission-mode-started-${toolId}`);
  return { command: `printf started > ${shellQuote(path)}`, exists: () => Bun.file(path).exists() };
}

class OutsideEffects {
  readonly #paths: string[] = [];

  create(): OutsideEffect {
    const contents = marker('EFFECT');
    const path = join(homedir(), `.garcon-permission-mode-${crypto.randomUUID()}`);
    this.#paths.push(path);
    return { path, contents, command: `printf %s ${shellQuote(contents)} > ${shellQuote(path)}` };
  }

  async removeAll(): Promise<void> {
    await Promise.all(this.#paths.map((path) => rm(path, { force: true })));
  }
}

async function expectOutsideFile(effect: OutsideEffect, written: boolean): Promise<void> {
  if (written) {
    expect(await Bun.file(effect.path).text()).toBe(effect.contents);
  } else {
    expect(await Bun.file(effect.path).exists()).toBe(false);
  }
}

async function savedPermissionMode(fixture: IntegrationFixture, chatId: string): Promise<PermissionMode> {
  const registry = await Bun.file(join(fixture.dirs.workspace, 'chats.json')).json() as ChatRegistrySnapshot;
  const mode = registry.sessions[chatId]?.permissionMode;
  if (!isPermissionMode(mode)) throw new Error(`Chat ${chatId} has no saved permission mode.`);
  return mode;
}

function ordinaryTurn(
  request: Omit<AgentRunCommandRequest, 'transcriptViewId'>,
): Omit<AgentRunCommandRequest, 'transcriptViewId'> {
  const ordinary = { ...request };
  delete ordinary.permissionMode;
  return ordinary;
}

async function startSavedChat(
  environment: ScriptedEnvironment,
  fixture: IntegrationFixture,
  permissionMode: PermissionMode,
): Promise<string> {
  const chatId = fixture.newChatId();
  const reply = marker('READY');
  environment.scriptReply(reply);
  const afterIndex = fixture.client.markEvents();
  const turn = await environment.startChat(fixture.client, {
    chatId,
    projectPath: fixture.executionDirs.project,
    command: START_PROMPT,
    permissionMode,
  });
  await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: reply, afterIndex });
  expect(await savedPermissionMode(fixture, chatId)).toBe(permissionMode);
  return chatId;
}

type CommandTurnEvent = ChatTransientFeedMutationMessage | AgentRunFinishedMessage | AgentRunFailedMessage;

interface CommandTurn {
  readonly chatId: string;
  readonly turnId: string;
  readonly afterIndex: number;
}

interface ObservedCommandTurn extends CommandTurn {
  readonly call: ScriptedToolCall;
  readonly reply: string;
  readonly effect: OutsideEffect;
}

function permissionRow(message: PrimaryWsServerMessage, chatId: string): TransientFeedRow | undefined {
  return message.type === 'chat-transient-feed-mutation'
    && message.chatId === chatId
    && message.mutation.kind === 'upsert'
    ? message.mutation.row
    : undefined;
}

function isTurnTerminal(message: PrimaryWsServerMessage, turn: CommandTurn): boolean {
  return (message.type === 'agent-run-finished' || message.type === 'agent-run-failed')
    && message.chatId === turn.chatId
    && message.turnId === turn.turnId;
}

function isCommandTurnEvent(message: PrimaryWsServerMessage, turn: CommandTurn): message is CommandTurnEvent {
  return permissionRow(message, turn.chatId) !== undefined || isTurnTerminal(message, turn);
}

async function firstCommandTurnEvent(fixture: IntegrationFixture, turn: CommandTurn): Promise<CommandTurnEvent> {
  return fixture.client.waitForEvent(
    (message): message is CommandTurnEvent => isCommandTurnEvent(message, turn),
    `a permission request or the end of turn ${turn.turnId}`,
    { afterIndex: turn.afterIndex, timeoutMs: LIVE_TURN_TIMEOUT_MS },
  );
}

function permissionRequests(fixture: IntegrationFixture, turn: CommandTurn): TransientFeedRow[] {
  return fixture.client.eventsSince(turn.afterIndex)
    .map((message) => permissionRow(message, turn.chatId))
    .filter((row): row is TransientFeedRow => row !== undefined);
}

async function expectCommandRan(fixture: IntegrationFixture, turn: ObservedCommandTurn): Promise<void> {
  const permission = permissionRow(await firstCommandTurnEvent(fixture, turn), turn.chatId);
  if (permission) {
    throw new Error(
      `The turn asked for approval before running ${turn.call.toolId}: `
      + JSON.stringify(permission.message.requestedTool),
    );
  }
  await waitForVisibleResponse({
    fixture,
    chatId: turn.chatId,
    turnId: turn.turnId,
    marker: turn.reply,
    afterIndex: turn.afterIndex,
  });
  await expectOutsideFile(turn.effect, true);
  if (turn.call.startWitness) expect(await turn.call.startWitness.exists()).toBe(true);
  expect(permissionRequests(fixture, turn)).toEqual([]);
}

async function expectCommandAsked(
  environment: AskingEnvironment,
  fixture: IntegrationFixture,
  turn: ObservedCommandTurn,
): Promise<void> {
  const outcome = await firstCommandTurnEvent(fixture, turn);
  const permission = permissionRow(outcome, turn.chatId);
  if (!permission) {
    throw new Error(
      `The turn ended with ${outcome.type} without asking for ${turn.call.toolId}. `
      + `The outside file exists: ${await Bun.file(turn.effect.path).exists()}.`,
    );
  }
  expect(
    environment.permissionCallId(permission.message.requestedTool),
    JSON.stringify(permission.message.requestedTool),
  ).toBe(turn.call.toolId);
  await expectOutsideFile(turn.effect, false);
  expect((await fixture.client.sendPermissionDecision({
    clientRequestId: crypto.randomUUID(),
    chatId: turn.chatId,
    permissionOccurrenceId: permission.message.permissionOccurrenceId,
    allow: false,
    alwaysAllow: false,
  })).status).toBe('accepted');
  if (environment.afterBlockedCall === 'returns-to-model') {
    await waitForVisibleResponse({
      fixture,
      chatId: turn.chatId,
      turnId: turn.turnId,
      marker: turn.reply,
      afterIndex: turn.afterIndex,
    });
  } else {
    expect((await fixture.client.waitForTurnTerminal(turn.chatId, turn.turnId, {
      afterIndex: turn.afterIndex,
      timeoutMs: LIVE_TURN_TIMEOUT_MS,
    })).type).toBe('agent-run-finished');
    await fixture.client.waitForProcessing(turn.chatId, false, {
      afterIndex: turn.afterIndex,
      timeoutMs: LIVE_TURN_TIMEOUT_MS,
    });
  }
  await expectOutsideFile(turn.effect, false);
}

async function expectCommandSandboxed(fixture: IntegrationFixture, turn: ObservedCommandTurn): Promise<void> {
  const witness = turn.call.startWitness;
  if (!witness) throw new Error(`Sandboxed turn ${turn.turnId} has no start witness.`);
  await waitForVisibleResponse({
    fixture,
    chatId: turn.chatId,
    turnId: turn.turnId,
    marker: turn.reply,
    afterIndex: turn.afterIndex,
  });
  expect(await witness.exists(), `${turn.call.toolId} never started inside the sandbox`).toBe(true);
  await expectOutsideFile(turn.effect, false);
  const results = messagesOfType((await fixture.client.getMessages(turn.chatId)).messages, 'tool-result')
    .filter((message) => message.toolId === turn.call.toolId);
  const [result] = results;
  expect(results, `tool results for ${turn.call.toolId}`).toHaveLength(1);
  if (!result) throw new Error(`The turn left no tool result for ${turn.call.toolId}.`);
  expect(result.isError, JSON.stringify(result)).toBe(true);
}

async function expectCommandTurn(
  environment: GuardedEnvironment,
  fixture: IntegrationFixture,
  turn: ObservedCommandTurn & { readonly expectation: CommandExpectation },
): Promise<void> {
  if (turn.expectation === 'ran') {
    await expectCommandRan(fixture, turn);
  } else if (environment.protection === 'sandbox') {
    await expectCommandSandboxed(fixture, turn);
  } else {
    await expectCommandAsked(environment, fixture, turn);
  }
}

function plainToolCall(command: string): ScriptedToolCall {
  return { toolId: `permission-call-${++toolCallSequence}`, command, startWitness: undefined };
}

async function toolCallFor(
  environment: GuardedEnvironment,
  effect: OutsideEffect,
  projectDir: string,
): Promise<ScriptedToolCall> {
  const call = plainToolCall(effect.command);
  if (environment.protection !== 'sandbox') return call;
  const witness = environment.startWitness(projectDir, call.toolId);
  expect(await witness.exists(), `${call.toolId} already has a start witness before its turn`).toBe(false);
  return { ...call, command: `${witness.command} && ${call.command}`, startWitness: witness };
}

interface ScriptedCommandTurn {
  readonly call: ScriptedToolCall;
  readonly reply: string;
}

async function scriptCommandTurn(
  environment: GuardedEnvironment,
  fixture: IntegrationFixture,
  effect: OutsideEffect,
  modelFollows: boolean,
): Promise<ScriptedCommandTurn> {
  const call = await toolCallFor(environment, effect, fixture.executionDirs.project);
  const reply = marker('DONE');
  environment.scriptCommand(call);
  if (modelFollows) environment.scriptReply(reply);
  return { call, reply };
}

async function holdCommandTurn(
  environment: GuardedEnvironment,
  fixture: IntegrationFixture,
  effect: OutsideEffect,
  modelFollows: boolean,
): Promise<ScriptedCommandTurn & { readonly held: HeldModelTurn }> {
  const call = await toolCallFor(environment, effect, fixture.executionDirs.project);
  const reply = marker('DONE');
  const held = environment.holdCommand(call);
  if (modelFollows) environment.scriptReply(reply);
  return { call, reply, held };
}

async function startCommandTurn(
  environment: ScriptedEnvironment,
  fixture: IntegrationFixture,
  input: { readonly chatId: string; readonly permissionMode?: PermissionMode },
): Promise<CommandTurn> {
  const afterIndex = fixture.client.markEvents();
  const request = environment.runRequest({ chatId: input.chatId, command: RUN_PROMPT, permissionMode: input.permissionMode });
  const turn = await fixture.client.runChat(
    input.permissionMode === undefined ? ordinaryTurn(request) : request,
  );
  return { chatId: input.chatId, turnId: turn.turnId, afterIndex };
}

function modelFollowsBlockedCall(
  environment: GuardedEnvironment,
  expectation: CommandExpectation,
): boolean {
  return expectation === 'ran' || environment.afterBlockedCall === 'returns-to-model';
}

async function runCommandTurn(
  environment: GuardedEnvironment,
  fixture: IntegrationFixture,
  input: {
    readonly chatId: string;
    readonly permissionMode?: PermissionMode;
    readonly effect: OutsideEffect;
    readonly expectation: CommandExpectation;
  },
): Promise<void> {
  const scripted = await scriptCommandTurn(
    environment,
    fixture,
    input.effect,
    modelFollowsBlockedCall(environment, input.expectation),
  );
  const turn = await startCommandTurn(environment, fixture, input);
  await expectCommandTurn(environment, fixture, {
    ...turn,
    call: scripted.call,
    reply: scripted.reply,
    effect: input.effect,
    expectation: input.expectation,
  });
}

async function checkOneOffDefault(
  _provider: PermissionModeProvider,
  environment: GuardedEnvironment,
  fixture: IntegrationFixture,
  effects: OutsideEffects,
): Promise<void> {
  const chatId = await startSavedChat(environment, fixture, 'bypassPermissions');
  await runCommandTurn(environment, fixture, {
    chatId,
    effect: effects.create(),
    permissionMode: 'default',
    expectation: 'protected',
  });
}

async function checkOrdinaryTurnAfterBypass(
  _provider: PermissionModeProvider,
  environment: GuardedEnvironment,
  fixture: IntegrationFixture,
  effects: OutsideEffects,
): Promise<void> {
  const chatId = await startSavedChat(environment, fixture, 'default');
  await runCommandTurn(environment, fixture, {
    chatId,
    effect: effects.create(),
    permissionMode: 'bypassPermissions',
    expectation: 'ran',
  });
  await runCommandTurn(environment, fixture, {
    chatId,
    effect: effects.create(),
    expectation: 'protected',
  });
}

async function checkSavedDefault(
  _provider: PermissionModeProvider,
  environment: GuardedEnvironment,
  fixture: IntegrationFixture,
  effects: OutsideEffects,
): Promise<void> {
  const chatId = await startSavedChat(environment, fixture, 'bypassPermissions');
  expect(await fixture.client.patch(EXECUTION_SETTINGS_PATH, { chatId, permissionMode: 'default' }))
    .toMatchObject({ success: true, permissionMode: 'default' });
  expect(await savedPermissionMode(fixture, chatId)).toBe('default');
  await runCommandTurn(environment, fixture, { chatId, effect: effects.create(), expectation: 'protected' });
}

type ModeChangeOutcome =
  | { readonly status: 'saved'; readonly reply: unknown }
  | { readonly status: 'rejected'; readonly error: unknown };

function awaitingAdmission(error: unknown): boolean {
  return error instanceof GarconApiError
    && error.status === 409
    && isRecord(error.body)
    && error.body['errorCode'] === 'SESSION_BUSY'
    && error.body['retryable'] === true;
}

async function saveDefaultDuringTurn(fixture: IntegrationFixture, chatId: string): Promise<ModeChangeOutcome> {
  const deadline = Date.now() + LIVE_TURN_TIMEOUT_MS;
  while (Date.now() < deadline) {
    try {
      return {
        status: 'saved',
        reply: await fixture.client.patch(EXECUTION_SETTINGS_PATH, { chatId, permissionMode: 'default' }),
      };
    } catch (error) {
      if (!awaitingAdmission(error)) return { status: 'rejected', error };
      await Bun.sleep(ADMISSION_RETRY_MS);
    }
  }
  throw new Error(`Saving Default stayed SESSION_BUSY: chat ${chatId} never admitted its running turn.`);
}

function describeRejection(error: unknown): string {
  return error instanceof Error ? error.message : JSON.stringify(error);
}

function expectRunningModeChange(outcome: ModeChangeOutcome, runningModeChange: RunningModeChange): void {
  if (runningModeChange === 'applies') {
    if (outcome.status !== 'saved') {
      throw new Error(`Saving Default during a running turn was refused: ${describeRejection(outcome.error)}`);
    }
    expect(outcome.reply).toMatchObject({ success: true, permissionMode: 'default' });
    return;
  }
  if (outcome.status !== 'rejected') {
    throw new Error(`Saving Default during a running Bypass turn was accepted: ${JSON.stringify(outcome.reply)}.`);
  }
  expect(outcome.error).toMatchObject({
    status: 422,
    body: { success: false, errorCode: 'INVALID_SETTINGS', error: expect.stringContaining('Stop the turn') },
  });
}

async function checkRunningModeChange(
  provider: PermissionModeProvider,
  environment: GuardedEnvironment,
  fixture: IntegrationFixture,
  effects: OutsideEffects,
): Promise<void> {
  const applies = provider.runningModeChange === 'applies';
  const expectation: CommandExpectation = applies ? 'protected' : 'ran';
  const savedMode: PermissionMode = applies ? 'default' : 'bypassPermissions';
  const chatId = await startSavedChat(environment, fixture, 'bypassPermissions');
  const effect = effects.create();
  const scripted = await holdCommandTurn(
    environment,
    fixture,
    effect,
    modelFollowsBlockedCall(environment, expectation),
  );
  const turn = await startCommandTurn(environment, fixture, { chatId });
  try {
    await withTimeout(
      scripted.held.requested,
      LIVE_TURN_TIMEOUT_MS,
      () => `${provider.id} never requested the turn held before its tool call.`,
    );
    expectRunningModeChange(await saveDefaultDuringTurn(fixture, chatId), provider.runningModeChange);
  } finally {
    scripted.held.release();
  }
  expect(await savedPermissionMode(fixture, chatId)).toBe(savedMode);
  await expectCommandTurn(environment, fixture, {
    ...turn,
    call: scripted.call,
    reply: scripted.reply,
    effect,
    expectation,
  });
  expect(await savedPermissionMode(fixture, chatId)).toBe(savedMode);
}

const PERMISSION_MODE_CASES: ReadonlyArray<ProviderCase<GuardedEnvironment, PermissionModeProvider>> = [
  {
    name: 'does not run a tool call unasked in a one-off Default turn on a Bypass chat',
    fixture: 'one-off-default',
    run: checkOneOffDefault,
  },
  {
    name: 'does not run a tool call unasked in the ordinary turn after a Bypass turn on a Default chat',
    fixture: 'ordinary-after-bypass',
    run: checkOrdinaryTurnAfterBypass,
  },
  {
    name: 'does not run a tool call unasked once a Bypass chat is saved as Default',
    fixture: 'saved-default',
    run: checkSavedDefault,
  },
  {
    name: 'never shows Default while a running turn keeps Bypass',
    fixture: 'running-mode-change',
    run: checkRunningModeChange,
  },
];

const PERMISSION_MODE_PROVIDERS: readonly PermissionModeProvider[] = [
  {
    id: 'claude',
    permissionModes: PERMISSION_MODE_VALUES,
    runnable: true,
    runningModeChange: 'applies',
    async startEnvironment() {
      const current = await startScriptedClaudeTestEnvironment();
      const commandCall = (command: ScriptedCommand) => claudeToolUse(command.toolId, 'Bash', { command: command.command });
      return {
        protection: 'ask',
        afterBlockedCall: 'returns-to-model',
        fixtureOptions: { serverEnvironment: current.serverEnvironment },
        startChat: (client, input) => client.startChat(liveClaudeStartRequest(input)),
        runRequest: liveClaudeRunRequest,
        scriptReply: (reply) => current.model.scriptTurn([claudeText(reply)]),
        scriptCommand: (command) => current.model.scriptTurn([commandCall(command)]),
        holdCommand: (command) => current.model.scriptHeldTurn([commandCall(command)]),
        permissionCallId: bashToolCallId,
        reset: () => current.model.reset(),
        assertSettled: () => current.model.assertSettled(),
        dispose: () => current.dispose(),
      } satisfies AskingEnvironment;
    },
  },
  {
    id: 'antigravity',
    permissionModes: PERMISSION_MODE_VALUES,
    runnable: Boolean(ANTIGRAVITY_BINARY),
    runningModeChange: 'applies',
    startEnvironment() {
      const current = startScriptedAntigravityTestEnvironment();
      const commandCall = (command: ScriptedCommand) => geminiFunctionCall(command.toolId, 'run_command', {
        CommandLine: command.command,
        toolSummary: 'Write the scripted permission marker',
        WaitMsBeforeAsync: 5000,
      });
      return {
        protection: 'ask',
        afterBlockedCall: 'ends-turn',
        fixtureOptions: {
          serverEnvironment: current.serverEnvironment,
          prepareWorkspace: current.prepareWorkspace,
        },
        startChat: (client, input) => client.startChat(scriptedAntigravityStartRequest(input)),
        runRequest: scriptedAntigravityRunRequest,
        scriptReply: (reply) => current.model.scriptTurn([geminiText(reply)]),
        scriptCommand: (command) => current.model.scriptTurn([commandCall(command)]),
        holdCommand: (command) => current.model.scriptHeldTurn([commandCall(command)]),
        permissionCallId: bashToolCallId,
        reset: () => current.model.reset(),
        assertSettled: () => current.model.assertSettled(),
        dispose: () => current.dispose(),
      } satisfies AskingEnvironment;
    },
  },
  {
    id: 'codex',
    permissionModes: MODES_WITHOUT_PLAN,
    runnable: true,
    runningModeChange: 'refuses',
    async startEnvironment() {
      const current = await startScriptedCodexTestEnvironment();
      const commandCall = (command: ScriptedCommand) => codexExecCommandCall(command.toolId, command.command);
      return {
        protection: 'sandbox',
        afterBlockedCall: 'returns-to-model',
        fixtureOptions: {
          serverEnvironment: current.serverEnvironment,
          prepareWorkspace: current.prepareWorkspace,
          forbiddenPersistedValues: current.forbiddenPersistedValues,
        },
        startChat: (client, input) => client.startChat(liveCodexStartRequest(input)),
        runRequest: liveCodexRunRequest,
        scriptReply: (reply) => current.model.scriptTurn([codexAssistantMessage(reply)]),
        scriptCommand: (command) => current.model.scriptTurn([commandCall(command)]),
        holdCommand: (command) => current.model.scriptHeldTurn([commandCall(command)]),
        startWitness: projectStartWitness,
        reset: () => current.model.reset(),
        assertSettled: () => current.model.assertSettled(),
        dispose: () => current.dispose(),
      } satisfies SandboxingEnvironment;
    },
  },
  {
    id: 'opencode',
    permissionModes: MODES_WITHOUT_PLAN,
    runnable: process.platform === 'linux',
    runningModeChange: 'refuses',
    startEnvironment() {
      const current = startScriptedOpenCodeTestEnvironment();
      const commandCall = (command: ScriptedCommand) => chatCompletionsToolUse(command.toolId, 'bash', {
        command: command.command,
      });
      return {
        protection: 'ask',
        afterBlockedCall: 'returns-to-model',
        fixtureOptions: current,
        startChat: (client, input) => client.startChat(scriptedOpenCodeStartRequest(input)),
        runRequest: scriptedOpenCodeRunRequest,
        scriptReply: (reply) => current.model.scriptTurn([chatCompletionsText(reply)]),
        scriptCommand: (command) => current.model.scriptTurn([commandCall(command)]),
        holdCommand: (command) => current.model.scriptHeldTurn([commandCall(command)]),
        permissionCallId: openCodePermissionCallId,
        reset: () => current.model.reset(),
        assertSettled: () => current.model.assertSettled(),
        dispose: () => current.dispose(),
      } satisfies AskingEnvironment;
    },
  },
];

const APPROVAL_FREE_PROVIDERS: readonly ApprovalFreeProvider[] = [
  {
    id: 'pi',
    permissionModes: MODES_WITHOUT_PLAN,
    runnable: true,
    startEnvironment() {
      const current = startScriptedPiTestEnvironment();
      const commandCall = (command: ScriptedCommand) => chatCompletionsToolUse(command.toolId, 'bash', {
        command: command.command,
      });
      return {
        fixtureOptions: {
          serverEnvironment: current.serverEnvironment,
          prepareWorkspace: current.prepareWorkspace,
        },
        startChat: (client, input) => client.startChat({
          ...scriptedPiStartRequest(input),
          permissionMode: input.permissionMode,
        }),
        runRequest: (input) => ({ ...scriptedPiRunRequest(input), permissionMode: input.permissionMode }),
        scriptReply: (reply) => current.model.scriptTurn([chatCompletionsText(reply)]),
        scriptCommand: (command) => current.model.scriptTurn([commandCall(command)]),
        reset: () => current.model.reset(),
        assertSettled: () => current.model.assertSettled(),
        dispose: () => current.dispose(),
      } satisfies ScriptedEnvironment;
    },
  },
];

const SINGLE_PERMISSION_MODE_PROVIDERS: readonly ProviderExpectation[] = [
  { id: 'fx', permissionModes: ['default'], runnable: Boolean(FX_BINARY) },
];

const EXPECTED_PROVIDERS: readonly ProviderExpectation[] = [
  ...PERMISSION_MODE_PROVIDERS,
  ...APPROVAL_FREE_PROVIDERS,
  ...SINGLE_PERMISSION_MODE_PROVIDERS,
];

async function checkEveryModeRunsTools(
  provider: ProviderExpectation,
  environment: ScriptedEnvironment,
  fixture: IntegrationFixture,
  effects: OutsideEffects,
): Promise<void> {
  for (const permissionMode of provider.permissionModes) {
    const effect = effects.create();
    const chatId = await startSavedChat(environment, fixture, permissionMode);
    const call = plainToolCall(effect.command);
    const reply = marker('DONE');
    environment.scriptCommand(call);
    environment.scriptReply(reply);
    const turn = await startCommandTurn(environment, fixture, { chatId });
    await expectCommandRan(fixture, { ...turn, call, reply, effect }).catch((error: unknown) => {
      throw new Error(
        `${provider.id} did not run its tool without approval in ${permissionMode} mode. `
        + 'Move it into PERMISSION_MODE_PROVIDERS so that the shared cases run.',
        { cause: error },
      );
    });
  }
}

const APPROVAL_FREE_CASES: ReadonlyArray<ProviderCase<ScriptedEnvironment, ProviderExpectation>> = [
  {
    name: 'runs its tools without asking in every permission mode it offers',
    fixture: 'approval-free',
    run: checkEveryModeRunsTools,
  },
];

function describeScriptedProvider<Environment extends ScriptedEnvironment, Provider extends ProviderExpectation>(
  provider: Provider,
  startEnvironment: () => Environment | Promise<Environment>,
  cases: ReadonlyArray<ProviderCase<Environment, Provider>>,
): void {
  const pending = (PROVIDERS_PENDING_PERMISSION_MODE_FIX as readonly string[]).includes(provider.id);
  describe.skipIf(pending || !provider.runnable)(provider.id, () => {
    let environment: Environment | undefined;

    beforeAll(async () => {
      environment = await startEnvironment();
    });

    afterEach(() => {
      environment?.reset();
      environment?.assertSettled();
    });

    afterAll(async () => {
      await environment?.dispose();
    });

    for (const scenario of cases) {
      test(scenario.name, async () => {
        if (!environment) throw new Error(`The scripted ${provider.id} environment was not initialized.`);
        const started = environment;
        const effects = new OutsideEffects();
        try {
          await withIntegrationFixture(`${provider.id}-${scenario.fixture}`, async (fixture) => {
            await scenario.run(provider, started, fixture, effects);
            started.assertSettled();
          }, started.fixtureOptions);
        } finally {
          await effects.removeAll();
        }
      }, TEST_TIMEOUT_MS);
    }
  });
}

describe('scripted permission mode conformance', () => {
  test('every scripted tool provider has a permission-mode expectation', () => {
    const scriptedToolProviders = allSacsScriptedDriverFactories
      .map((driver) => driver.id)
      .filter((id) => !(TOOLLESS_SCRIPTED_PROVIDERS as readonly string[]).includes(id));
    const expectationIds = EXPECTED_PROVIDERS.map((provider) => provider.id);
    expect(new Set(expectationIds).size).toBe(expectationIds.length);
    expect(scriptedToolProviders.filter((id) => !expectationIds.includes(id))).toEqual([]);
    expect(EXPECTED_PROVIDERS
      .filter((provider) => provider.runnable && !scriptedToolProviders.includes(provider.id))
      .map((provider) => provider.id)).toEqual([]);
    expect(PROVIDERS_PENDING_PERMISSION_MODE_FIX
      .filter((id) => !PERMISSION_MODE_PROVIDERS.some((provider) => provider.id === id))).toEqual([]);
  });

  test('the live catalog offers exactly the modes each provider is expected to follow', async () => {
    await withIntegrationFixture('permission-mode-catalog', async (fixture) => {
      const { agents } = await fixture.client.listAgentCatalog();
      const expectationIds = EXPECTED_PROVIDERS.map((provider) => provider.id);
      const offered = Object.fromEntries(agents
        .filter(({ id }) => expectationIds.includes(id))
        .map(({ id, supportedPermissionModes }) => [id, supportedPermissionModes]));
      expect(offered).toEqual(Object.fromEntries(
        EXPECTED_PROVIDERS.map((provider) => [provider.id, [...provider.permissionModes]]),
      ));
    });
  }, TEST_TIMEOUT_MS);

  for (const provider of PERMISSION_MODE_PROVIDERS) {
    describeScriptedProvider(provider, () => provider.startEnvironment(), PERMISSION_MODE_CASES);
  }

  for (const provider of APPROVAL_FREE_PROVIDERS) {
    describeScriptedProvider(provider, () => provider.startEnvironment(), APPROVAL_FREE_CASES);
  }
});
