// Child process for loopback-requests.test.ts: one client request under the
// proxy variables its parent sets.
import { GarconClient } from '../garcon-client.js';

const client = new GarconClient({
  baseUrl: process.argv[2]!,
  instanceId: 'synthetic-controller',
  endpointInstanceId: 'synthetic-controller',
  defaultExecutorId: 'local',
  workspaceName: null,
  localCapability: 'synthetic-capability',
  workspaceDir: null,
});
try {
  console.log(JSON.stringify({ chatId: await client.lookupNativeSession({ nativeSessionId: 'synthetic-native' }) }));
} catch (error) {
  console.log(JSON.stringify({ error: error instanceof Error ? error.message : String(error) }));
}
