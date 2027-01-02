import { providerJourney } from '../../acceptance/provider.js';
import { startScriptedPiTestEnvironment, scriptedPiStartRequest } from '../../support/scripted-pi.js';
import { chatCompletionsText } from '../../support/fake-chat-completions-model.js';

providerJourney('pi', scriptedPiStartRequest, startScriptedPiTestEnvironment, chatCompletionsText);
