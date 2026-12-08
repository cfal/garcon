import { readdir, readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { MODEL_FIXTURES, PROJECT_FIXTURES, type ModelFixture, type ProjectFixture } from './environment.js';
import { isObject, type Json } from './wildcard.js';

// `auth` selects the credential a request carries: the parity session token
// (default), none, or a syntactically valid token signed with another secret.
export type RequestAuth = 'token' | 'none' | 'forged';

export interface HttpStep {
  method: string;
  // Relative to the server's base URL. `originPath` addresses the origin root
  // instead, for requests outside a base-path mount.
  path?: string;
  originPath?: string;
  headers?: Record<string, string>;
  // Appended as separate HTTP/1.1 fields after the regular headers and credential.
  rawHeaders?: [name: string, value: string][];
  json?: Json;
  body?: string;
  auth?: RequestAuth;
  waitForModelRequest?: true;
  waitForTurnReceipt?: true;
  waitForQueueFailure?: string;
  waitForChatMetadata?: true;
}

export interface WebSocketStep {
  path: string;
  auth?: RequestAuth;
  protocols?: string[];
  send?: Json[];
  // After opening the socket, activate this chat and collect its drift notice.
  activateChat?: string;
  // Replies carry a `clientRequestId` or terminal `attachmentId` the step sent.
  // They are collected until `frames` arrive, the socket closes, or the
  // socket stays quiet for `quietMs`. Unsolicited broadcasts are not
  // recorded, since their timing is not controlled by the step. Without a
  // terminal attachment, the step keeps listening for `quietMs` after `frames`
  // arrive and fails if another correlated reply follows.
  frames?: number;
  quietMs?: number;
  // An opened socket must see the correlated reload result or request error before it settles.
  waitForReloadTerminal?: true;
}

export function reloadCaptureRequest(messages: readonly Json[] | undefined) {
  const request = messages?.length === 1 ? messages[0] : undefined;
  if (!isObject(request) || request.type !== 'chat-reload'
    || typeof request.clientRequestId !== 'string' || !request.clientRequestId
    || typeof request.chatId !== 'string' || !request.chatId) return undefined;
  return { clientRequestId: request.clientRequestId, chatId: request.chatId };
}

export interface ScenarioStep {
  name: string;
  http?: HttpStep;
  ws?: WebSocketStep;
  // Stops the server and starts it again on the same directories. Its case
  // holds what the stopped server left, and later steps read it back.
  restart?: true;
}

// The case after a scenario's steps that holds what the stopped server left
// in config/ and workspace/. No step can take its name.
export const DISK_SNAPSHOT = 'disk-snapshot';

export interface Scenario {
  name: string;
  description: string;
  server?: {
    basePath?: string;
    files?: Record<string, string>;
    transcriptViews?: Record<string, string>;
    transcriptFixture?: 'claude-drift' | 'replay-pages';
    projectFixture?: ProjectFixture;
    terminalFixture?: 'quiet-shell';
    agentCliFixture?: 'fail-start';
    modelFixture?: ModelFixture;
    // `none` starts the server without a provisioned account.
    account?: 'provisioned' | 'none';
    // `disabled` starts the server with authentication disabled.
    auth?: 'enabled' | 'disabled';
  };
  steps: ScenarioStep[];
  // Generates trap variants for every step; see traps.ts.
  traps?: boolean;
}

const SCENARIO_DIRECTORY = 'parity/scenarios';

export function assertScenario(value: unknown, file: string): asserts value is Scenario {
  const scenario = value as Partial<Scenario>;
  if (typeof scenario?.name !== 'string' || !Array.isArray(scenario.steps)) {
    throw new Error(`${file}: a scenario needs a name and steps`);
  }
  if (scenario.server?.account !== undefined && scenario.server.account !== 'provisioned' && scenario.server.account !== 'none') {
    throw new Error(`${file}: server.account is "provisioned" or "none"`);
  }
  if (scenario.server?.auth !== undefined && scenario.server.auth !== 'enabled' && scenario.server.auth !== 'disabled') {
    throw new Error(`${file}: server.auth is "enabled" or "disabled"`);
  }
  const views = scenario.server?.transcriptViews;
  if (views !== undefined && (!views || typeof views !== 'object' || Array.isArray(views)
    || Object.values(views).some((view) => typeof view !== 'string' || view.length === 0))) {
    throw new Error(`${file}: server.transcriptViews must map chat IDs to non-empty view IDs`);
  }
  const transcriptFixture = scenario.server?.transcriptFixture;
  if (transcriptFixture !== undefined && transcriptFixture !== 'claude-drift' && transcriptFixture !== 'replay-pages') {
    throw new Error(`${file}: server.transcriptFixture is "claude-drift" or "replay-pages"`);
  }
  const fixture = scenario.server?.projectFixture;
  if (fixture !== undefined && !PROJECT_FIXTURES.includes(fixture)) {
    throw new Error(`${file}: server.projectFixture must be one of ${PROJECT_FIXTURES.join(', ')}`);
  }
  if (scenario.server?.terminalFixture !== undefined && scenario.server.terminalFixture !== 'quiet-shell') {
    throw new Error(`${file}: server.terminalFixture is "quiet-shell"`);
  }
  if (scenario.server?.agentCliFixture !== undefined && scenario.server.agentCliFixture !== 'fail-start') {
    throw new Error(`${file}: server.agentCliFixture is "fail-start"`);
  }
  const modelFixture = scenario.server?.modelFixture;
  if (modelFixture !== undefined && !MODEL_FIXTURES.includes(modelFixture)) {
    throw new Error(`${file}: server.modelFixture must be one of ${MODEL_FIXTURES.join(', ')}`);
  }
  const names = new Set<string>();
  for (const step of scenario.steps) {
    if (typeof step?.name !== 'string' || [step.http, step.ws, step.restart].filter((part) => part !== undefined).length !== 1) {
      throw new Error(`${file}: every step needs a name and exactly one of http, ws, or restart`);
    }
    if (step.restart !== undefined && step.restart !== true) {
      throw new Error(`${file}: ${step.name}: restart is true or absent`);
    }
    if (step.ws?.activateChat !== undefined
      && (typeof step.ws.activateChat !== 'string' || step.ws.activateChat.length === 0 || step.ws.frames !== 1 || step.ws.send?.length)) {
      throw new Error(`${file}: ${step.name}: activateChat requires a chat ID, one frame, and no other request`);
    }
    if (step.ws?.waitForReloadTerminal !== undefined && (step.ws.waitForReloadTerminal !== true
      || !reloadCaptureRequest(step.ws.send) || !Number.isSafeInteger(step.ws.frames) || step.ws.frames! < 1)) {
      throw new Error(`${file}: ${step.name}: waitForReloadTerminal requires one identified chat-reload and a positive frame limit`);
    }
    const rawHeaders = step.http?.rawHeaders;
    if (rawHeaders !== undefined && (!Array.isArray(rawHeaders)
      || rawHeaders.some((pair) => !Array.isArray(pair) || pair.length !== 2 || pair.some((item) => typeof item !== 'string')))) {
      throw new Error(`${file}: ${step.name}: rawHeaders must be an array of [name, value] string pairs`);
    }
    if (step.http?.waitForTurnReceipt !== undefined && (step.http.waitForTurnReceipt !== true
      || step.http.method !== 'GET' || step.http.path?.split('?')[0] !== '/api/v1/chats/turn-receipt')) {
      throw new Error(`${file}: ${step.name}: waitForTurnReceipt applies only to GET /api/v1/chats/turn-receipt`);
    }
    if (step.http?.waitForQueueFailure !== undefined && (typeof step.http.waitForQueueFailure !== 'string'
      || !step.http.waitForQueueFailure || step.http.method !== 'GET'
      || step.http.path?.split('?')[0] !== '/api/v1/chats/queue')) {
      throw new Error(`${file}: ${step.name}: waitForQueueFailure needs an entry ID on GET /api/v1/chats/queue`);
    }
    if (step.http?.waitForChatMetadata !== undefined && (step.http.waitForChatMetadata !== true
      || step.http.method !== 'GET' || step.http.path?.split('?')[0] !== '/api/v1/chats/details')) {
      throw new Error(`${file}: ${step.name}: waitForChatMetadata applies only to GET /api/v1/chats/details`);
    }
    if (step.http?.waitForModelRequest !== undefined && (step.http.waitForModelRequest !== true
      || (modelFixture !== 'openai-sse' && modelFixture !== 'openai-sse-terminal-order'))) {
      throw new Error(`${file}: ${step.name}: waitForModelRequest requires a supported held model fixture`);
    }
    if (step.name === DISK_SNAPSHOT) throw new Error(`${file}: ${step.name} is reserved for the disk snapshot case`);
    if (names.has(step.name)) throw new Error(`${file}: duplicate step ${step.name}`);
    names.add(step.name);
  }
}

export async function loadScenarios(repoRoot: string, only?: string): Promise<Scenario[]> {
  const directory = join(repoRoot, SCENARIO_DIRECTORY);
  const files = (await readdir(directory)).filter((file) => file.endsWith('.json')).sort();
  const scenarios: Scenario[] = [];
  for (const file of files) {
    const parsed: unknown = JSON.parse(await readFile(join(directory, file), 'utf8'));
    assertScenario(parsed, file);
    if (`${parsed.name}.json` !== file) throw new Error(`${file}: name must match the file name`);
    if (only === undefined || parsed.name === only) scenarios.push(parsed);
  }
  if (only !== undefined && scenarios.length === 0) throw new Error(`Unknown scenario: ${only}`);
  return scenarios;
}
