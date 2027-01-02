import { providerJourney } from '../../acceptance/provider.js';
import { startScriptedOpenCodeTestEnvironment, scriptedOpenCodeStartRequest } from '../../support/scripted-opencode.js';
import { chatCompletionsText } from '../../support/fake-chat-completions-model.js';

providerJourney('opencode', scriptedOpenCodeStartRequest, startScriptedOpenCodeTestEnvironment, chatCompletionsText);
