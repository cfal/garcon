import { providerJourney } from '../../acceptance/provider.js';
import { startScriptedPiTestEnvironment, scriptedPiStartRequest } from '../../support/scripted-pi.js';
import { chatCompletionsText } from '../../support/fake-chat-completions-model.js';

providerJourney('pi', scriptedPiStartRequest, async (prompt, answer) => {
  const environment = await startScriptedPiTestEnvironment();
  environment.model.scriptTurn([chatCompletionsText(prompt)]);
  environment.model.scriptTurn([chatCompletionsText(answer)]);
  return environment;
});
