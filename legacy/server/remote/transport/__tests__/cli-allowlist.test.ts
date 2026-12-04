import { expect, test } from 'bun:test';
import { GarconClient } from '../../../../cli/garcon-client.js';
import { CLI_OPERATIONS, cliRoute } from '../cli-protocol.js';

test('the reverse CLI allowlist accounts for every client HTTP operation and nothing else', async () => {
  const operations = new Set<string>();
  const chatId = '1234567890123456';
  const fetcher = Object.assign(async (input: RequestInfo | URL, init?: RequestInit) => {
    const path = new URL(input instanceof Request ? input.url : String(input)).pathname;
    operations.add(cliRoute(init?.method ?? 'GET', path).operation);
    if (path === '/api/v1/chats/tags' && init?.method === 'GET') return Response.json({ success: true, chatId, tags: [] });
    return Response.json({ error: 'Synthetic boundary rejection', errorCode: 'VALIDATION_FAILED', retryable: false }, { status: 400 });
  }, { preconnect() {} }) satisfies typeof fetch;
  const client = new GarconClient({ baseUrl: 'http://127.0.0.1:1', instanceId: 'controller', endpointInstanceId: 'endpoint',
    defaultExecutorId: 'local', workspaceName: null, localCapability: 'synthetic', fetch: fetcher });
  type Operation = Exclude<keyof GarconClient, 'defaultExecutorId' | 'workspaceName' | 'serverInstanceId' | 'verifyRuntime'>;
  // Minimal payloads exercise transport paths; the fake endpoint rejects before application DTO parsing.
  const args = {
    getModelCatalog: [], getSettings: [], getPreambles: [], listChats: [],
    getChatMessages: [{ chatId }], searchChats: [{ query: 'synthetic' }],
    getTranscriptSearchStatus: [], rebuildTranscriptSearch: [], setTranscriptSearchEnabled: [true],
    getChatSnapshot: [chatId, 0], getTranscriptExport: [{ chatId, format: 'json', exclusions: [] }],
    getChatHandoffArtifact: [{ chatId, contextWindowTokens: 1000 }],
    lookupNativeSession: [{ nativeSessionId: 'synthetic' }],
    startChat: [{ chatId }], runChat: [{ chatId }], forkChat: [{ chatId }], forkRun: [{ chatId }],
    steerChat: [{ chatId }], stopChat: [{ chatId }], decidePermission: [{ chatId }],
    getChatRowTarget: [chatId], addChatRow: [{ chatId }], updateChatTitle: [{ chatId }],
    setChatPinned: [{ chatId }], setChatArchived: [{ chatId }], setChatTags: [{ chatId, tags: [] }],
    setChatParent: [{ chatId, parentChatId: null }],
    getTurnReceipt: [chatId, 'synthetic'], getTicketBootstrap: [], getTicketProjectDefault: ['/synthetic'],
    listTickets: [{}], readTicket: [{ ticketId: 'synthetic' }], getTicketHistory: [{ ticketId: 'synthetic' }],
    mutateTicket: [{}],
    getScheduledPrompts: [], createScheduledPrompt: [{}], updateScheduledPrompt: [{}],
    setScheduledPromptEnabled: [{}], deleteScheduledPrompt: [{}],
    listExecutors: [], createExecutor: [{}], updateExecutor: ['11111111-1111-4111-8111-111111111111', {}],
    deleteExecutor: ['11111111-1111-4111-8111-111111111111'], getExecutorConnection: ['11111111-1111-4111-8111-111111111111'],
    getExecutorProviders: [], assignExecutorProvider: ['local', 'synthetic'], unassignExecutorProvider: ['local', 'synthetic'],
  } satisfies Record<Operation, unknown[]>;
  expect(Object.entries(Object.getOwnPropertyDescriptors(GarconClient.prototype))
    .filter(([name, descriptor]) => typeof descriptor.value === 'function' && name !== 'constructor' && name !== 'verifyRuntime')
    .map(([name]) => name).sort()).toEqual(Object.keys(args).sort());
  for (const [name, parameters] of Object.entries(args)) {
    await Reflect.apply(client[name as Operation], client, parameters).catch(() => {});
  }
  expect([...operations].sort()).toEqual(Object.keys(CLI_OPERATIONS).sort());
  expect(() => cliRoute('GET', '/api/v1/app/generation/effective'))
    .toThrow('This operation is not available through the CLI gateway');
});
