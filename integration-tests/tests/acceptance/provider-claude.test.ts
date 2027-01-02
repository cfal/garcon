import { providerJourney } from '../../acceptance/provider.js';
import { startScriptedClaudeTestEnvironment } from '../../support/scripted-claude.js';
import { liveClaudeStartRequest } from '../../support/live-claude.js';
import { claudeText } from '../../support/fake-claude-model.js';

providerJourney('claude', liveClaudeStartRequest, startScriptedClaudeTestEnvironment, claudeText);
