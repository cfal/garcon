import { providerJourney } from '../../acceptance/provider.js';
import { startScriptedCodexTestEnvironment } from '../../support/scripted-codex.js';
import { liveCodexStartRequest } from '../../support/live-codex.js';
import { codexAssistantMessage } from '../../support/fake-codex-model.js';

providerJourney('codex', liveCodexStartRequest, startScriptedCodexTestEnvironment, codexAssistantMessage);
