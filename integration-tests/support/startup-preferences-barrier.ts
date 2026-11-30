import type { StartChatCommandRequest, StartChatCommandResponse } from '../../common/chat-command-contracts.js';
import { effectiveExecutorId } from '../../common/executors.js';
import type { RemoteSettingsSnapshot } from '../../common/settings.js';
import type { SettingsChangedMessage } from '../../common/ws-events.js';
import type { GarconTestClient } from './garcon-client.js';

export async function startAndObserveStartupPreferences(
  client: GarconTestClient,
  request: StartChatCommandRequest,
): Promise<StartChatCommandResponse> {
  if (request.origin !== 'interactive') throw new Error('Only interactive starts publish startup preferences.');
  // The fixture serializes starts, so the next version and its first recent identify this start.
  const snapshot = await client.get<RemoteSettingsSnapshot>('/api/v1/app/settings');
  const expectedVersion = snapshot.version + 1;
  const executorId = request.executorId ?? client.executorId;
  const afterIndex = client.markEvents();
  const accepted = await client.startChat(request);
  await client.waitForEvent((event): event is SettingsChangedMessage => {
    if (event.type !== 'settings-changed' || event.settings.version !== expectedVersion) return false;
    const recent = event.settings.recentAgentSettings[0];
    return recent !== undefined
      && effectiveExecutorId(recent.executorId) === executorId
      && recent.agentId === request.agentId
      && recent.model === request.model
      && recent.apiProviderId === (request.apiProviderId ?? null)
      && recent.modelEndpointId === (request.modelEndpointId ?? null);
  }, `startup preferences version ${expectedVersion} for chat ${request.chatId}`, { afterIndex });
  return accepted;
}
