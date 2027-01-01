import { providerJourney } from '../../acceptance/provider.js';
import { startScriptedClaudeTestEnvironment } from '../../support/scripted-claude.js';
import { liveClaudeStartRequest } from '../../support/live-claude.js';
import { claudeText } from '../../support/fake-claude-model.js';

providerJourney('claude', liveClaudeStartRequest, async (prompt, answer) => {
  const environment = await startScriptedClaudeTestEnvironment();
  environment.model.scriptTurn([claudeText(prompt)]);
  environment.model.scriptTurn([claudeText(answer)]);
  return environment;
});
