import { DIRECT_OPENAI_CHAT_COMPLETIONS_COMPATIBLE_AGENT_ID } from '../../contract/agents.js';
import { defaultAgentIntegrations } from '../../legacy/server/runtime/agents/default-agent-integrations.js';

// Preloads only in the reference controller process. The worker keeps its real roster.
const direct = defaultAgentIntegrations.findIndex(
  (integration) => integration.integrationId === DIRECT_OPENAI_CHAT_COMPLETIONS_COMPATIBLE_AGENT_ID,
);
if (direct < 0) throw new Error('Expected a Local Direct Chat Completions integration to remove');
defaultAgentIntegrations.splice(direct, 1);
