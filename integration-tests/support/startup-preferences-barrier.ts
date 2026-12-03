import type { StartChatCommandRequest, StartChatCommandResponse } from '../../contract/chat-command-contracts.js';
import type { RemoteSettingsSnapshot } from '../../contract/settings.js';
import type { SettingsChangedMessage } from '../../contract/ws-events.js';
import type { DirectStartInput, GarconTestClient } from './garcon-client.js';
import type { IntegrationFixture } from './integration-fixture.js';
import { matchesStartupSelection, startupSelection } from './startup-preferences-observer.js';

// A restart closes the controller's sockets, so a settings-changed still being built is never
// delivered. Only trace capture records that frame, so the wait applies only while tracing.
export async function waitForFixtureSettings(client: GarconTestClient, version?: number): Promise<void> {
  if (!process.env.GARCON_TEST_TRACE_DIR) return;
  await client.waitForEvent(
    (event): event is SettingsChangedMessage => event.type === 'settings-changed'
      && (version === undefined || event.settings.version === version),
    `initial fixture settings${version === undefined ? '' : ` version ${version}`} before restart`,
    { timeoutMs: 10_000 },
  );
}

export async function captureFixtureSettingsBeforeRestart(client: GarconTestClient): Promise<void> {
  if (!process.env.GARCON_TEST_TRACE_DIR) return;
  await waitForFixtureSettings(client);
  await client.ping();
}

export function startOpenAiAndObserveStartupPreferences(
  fixture: Pick<IntegrationFixture, 'client' | 'fakeProviders'>,
  input: DirectStartInput,
): Promise<StartChatCommandResponse> {
  const held = fixture.fakeProviders.openAi.holdNext({ lastUserText: input.content });
  return startAndObserveStartupPreferences(fixture.client, fixture.client.directStartRequest(input))
    .finally(() => held.releaseEcho());
}

export async function startAndObserveStartupPreferences(
  client: GarconTestClient,
  request: StartChatCommandRequest,
): Promise<StartChatCommandResponse> {
  if (request.origin !== 'interactive') throw new Error('Only interactive starts publish startup preferences.');
  if (process.env.GARCON_TEST_TRACE_DIR) {
    const accepted = await client.startChat(request);
    await client.waitForStartupPreferences();
    return accepted;
  }
  // The fixture serializes starts, so the next version and its first recent identify this start.
  const snapshot = await client.get<RemoteSettingsSnapshot>('/api/v1/app/settings');
  const expectedVersion = snapshot.version + 1;
  const afterIndex = client.markEvents();
  const accepted = await client.startChat(request);
  const selection = startupSelection(request, client.executorId, accepted);
  await client.waitForEvent((event): event is SettingsChangedMessage =>
    event.type === 'settings-changed' && event.settings.version === expectedVersion
    && matchesStartupSelection(event.settings, selection),
  `startup preferences version ${expectedVersion} for chat ${request.chatId}`, { afterIndex });
  return accepted;
}
