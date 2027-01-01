import { providerJourney } from '../../acceptance/provider.js';
import { startScriptedOpenCodeTestEnvironment, scriptedOpenCodeStartRequest } from '../../support/scripted-opencode.js';
import { chatCompletionsText } from '../../support/fake-chat-completions-model.js';

providerJourney('opencode', scriptedOpenCodeStartRequest, async (prompt, answer) => {
  const environment = await startScriptedOpenCodeTestEnvironment();
  environment.model.scriptTurn([chatCompletionsText(prompt)]);
  environment.model.scriptTurn([chatCompletionsText(answer)]);
  return environment;
});
