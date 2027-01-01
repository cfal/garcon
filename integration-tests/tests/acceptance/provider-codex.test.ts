import { providerJourney } from '../../acceptance/provider.js';
import { startScriptedCodexTestEnvironment } from '../../support/scripted-codex.js';
import { liveCodexStartRequest } from '../../support/live-codex.js';
import { codexAssistantMessage } from '../../support/fake-codex-model.js';

providerJourney('codex', liveCodexStartRequest, async (prompt, answer) => {
  const environment = await startScriptedCodexTestEnvironment();
  environment.model.scriptTurn([codexAssistantMessage(prompt)]);
  environment.model.scriptTurn([codexAssistantMessage(answer)]);
  return environment;
});
