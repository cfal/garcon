import { createPathNativeSessionCodec } from '../../../../legacy/server-agents/common/src/native-session/path-native-session.ts';
import { createFactoryNativeActivityProbe } from '../../../../legacy/server-agents/factory/src/agents/factory/native-activity.ts';
import { createPiNativeActivityProbe } from '../../../../legacy/server-agents/pi/src/agents/pi/native-activity.ts';

const [provider, path] = process.argv.slice(2);
if ((provider !== 'factory' && provider !== 'pi') || !path) {
  throw new Error('Expected a Factory or Pi session path');
}
const nativeSessions = createPathNativeSessionCodec(provider);
const ref = nativeSessions.encode({ path, agentSessionId: 'synthetic-session', modelEndpointId: null });
if (!ref) throw new Error('Cannot encode the synthetic native session');
const factory = provider === 'factory' ? createFactoryNativeActivityProbe : createPiNativeActivityProbe;
const result = await factory(nativeSessions).lastActivity(ref, new AbortController().signal);
process.stdout.write(JSON.stringify(result));
