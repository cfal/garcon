import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { join, resolve } from 'node:path';
import { tmpdir } from 'node:os';
import { expect } from 'bun:test';
import { assertBombadilNotInterrupted, BombadilRunError, bombadilArtifactRoot, runBombadil } from '../bombadil/run.js';
import { DESKTOP_VIEWPORT, SEED_TURNS_PER_CHAT, type ViewportSize } from '../bombadil/campaign-catalog.js';
import { ACTIVE_STEP_COUNT } from '../bombadil/active.js';
import { appendCampaignSummaryRecord, buildCampaignSummary } from '../bombadil/summary.js';
import type { TraceSummary } from '../bombadil/trace.js';
import { terminalOutcomesMatch, type ExpectedTurn } from '../bombadil/settlement.js';
import { draftsMatch } from '../bombadil/properties.js';
import type { AcceptedTurn, BrowserConfig, Campaign } from '../bombadil/browser.js';
import type { ChatMessagesMessage } from '../../contract/ws-events.js';
import { assistantContents, userContents, userMessages } from './chat-assertions.js';
import { withIntegrationFixture } from './integration-fixture.js';
import { requireCurrentWebBuild } from './web-build-gate.js';

const ROOT = resolve(import.meta.dir, '../..');
const campaignPrompts: Record<Campaign, string[]> = {
  navigation: [],
  submission: ['bombadilclick', 'bombadilenter'],
  queue: ['bombadilheld', 'bombadilafterstop'],
  active: ['activeheld', 'activeedited'],
};

const heldPlan: Record<Campaign, { held: string | null; followUp: string | null }> = {
  navigation: { held: null, followUp: null },
  submission: { held: null, followUp: null },
  queue: { held: 'bombadilheld', followUp: 'bombadilafterstop' },
  active: { held: 'activeheld', followUp: 'activeedited' },
};

export interface CampaignRunOptions {
  campaign: Campaign;
  instrument?: boolean;
  viewport?: ViewportSize;
  seconds?: number;
}

export async function runBombadilCampaign({ campaign, instrument = false, viewport = DESKTOP_VIEWPORT, seconds }: CampaignRunOptions): Promise<void> {
  assertBombadilNotInterrupted();
  const signal = AbortSignal.timeout(120_000);
  await requireCurrentWebBuild();
  const artifactRoot = bombadilArtifactRoot();
  await mkdir(artifactRoot, { recursive: true });
  const artifacts = await mkdtemp(join(artifactRoot, `${campaign}-`));
  const privateDirectory = await mkdtemp(join(tmpdir(), 'garcon-bombadil-'));
  const campaignStartedAt = performance.now();
  let fixtureDiagnostics: (() => unknown) | undefined;
  let traceSummary: TraceSummary | undefined;
  let failureMessage: string | undefined;
  let failureError: unknown;
  let summaryWriteError: unknown;
  let cleanupError: unknown;
  let backend = process.env.GARCON_TEST_EXECUTION_BACKEND ?? 'local';
  let token: string | undefined;
  const redactSecrets = (text: string): string => {
    let result = text;
    for (const secret of [token, privateDirectory]) {
      if (secret) result = result.split(secret).join('[REDACTED]');
    }
    return result;
  };
  try {
    await withIntegrationFixture(`bombadil-${campaign}`, async fixture => {
      token = fixture.garcon.authToken ?? undefined;
      fixtureDiagnostics = () => fixture.diagnostics();
      backend = fixture.diagnostics().executionBackend;
      const { client, executionDirs, directAgents, fakeProviders } = fixture;
      const chatA = '1700000000000001';
      const chatB = '1700000000000002';
      const expectedTurns: ExpectedTurn[] = [];
      for (const [chatId, content] of [[chatA, 'bombadilalpha'], [chatB, 'bombadilbravo']]) {
        for (let index = 0; index < SEED_TURNS_PER_CHAT; index++) {
          const input = { chatId, content: `${content}${index}`, projectPath: executionDirs.project, agent: directAgents.openAi };
          const started = index === 0 ? await client.startDirectChat(input) : await client.runDirectChat(input);
          if (!started.turnId) throw new Error('Seed command is missing its turn identity');
          expectedTurns.push({ chatId, turnId: started.turnId, outcome: 'finished' });
          expect(await client.waitForTurnTerminal(chatId, started.turnId)).toMatchObject({ type: 'agent-run-finished', outcome: 'finished', exitCode: 0 });
        }
      }
      const beforeA = await client.getMessages(chatA, { limit: 200 });
      const beforeB = await client.getMessages(chatB, { limit: 200 });
      const plan = heldPlan[campaign];
      const held = plan.held ? fakeProviders.openAi.holdNext({ lastUserText: plan.held }) : null;
      if (held && plan.held) {
        held.allowAbort();
        const started = await client.runDirectChat({ chatId: chatA, content: plan.held, agent: directAgents.openAi });
        if (!started.turnId) throw new Error('Held command is missing its turn identity');
        expectedTurns.push({ chatId: chatA, turnId: started.turnId, outcome: 'interrupted' });
        await held.received;
      }
      try {
        const config: BrowserConfig = {
          origin: fixture.garcon.baseUrl, token: fixture.garcon.authToken!, runId: crypto.randomUUID(), chatA, chatB, campaign,
        };
        const specification = join(privateDirectory, 'entry.ts');
        await writeFile(specification, `import { createSpecification } from ${JSON.stringify(join(ROOT, 'integration-tests/bombadil/specification.ts'))};
export { noUncaughtExceptions, noUnhandledPromiseRejections, noConsoleErrors } from '@antithesishq/bombadil/browser/defaults/properties';
const specification = createSpecification(${JSON.stringify(config)});
export const workflow = specification.actions;
export const invariants = specification.properties;
`, { mode: 0o600 });
        await writeFile(join(artifacts, 'fixture.json'), JSON.stringify({
          campaign, backend: fixture.diagnostics().executionBackend, executorId: client.executorId,
          recipe: { chatA, chatB, prompts: ['bombadilalpha', 'bombadilbravo'], turnsPerChat: SEED_TURNS_PER_CHAT },
          webBuild: JSON.parse(await readFile(join(ROOT, 'web/build/.garcon-build-input-hash'), 'utf8')),
        }, null, 2));
        const summary = await runBombadil({
          origin: `${config.origin}/chat/${chatA}`,
          specification, privateDirectory, artifacts, instrument, signal,
          seconds: seconds ?? (campaign === 'queue' ? 60 : 35), viewport,
          redact: [config.token, privateDirectory],
          reproduce: process.env.BOMBADIL_REPRODUCE,
          sources: ['browser.ts', 'properties.ts', 'specification.ts', ...(campaign === 'active' ? ['active.ts'] : [])]
            .map(name => join(ROOT, 'integration-tests/bombadil', name)),
        });
        traceSummary = summary;
        console.log(`Bombadil ${campaign}: ${summary.states} states, ${summary.actions} actions, largest capture gap ${Math.round(summary.maxCaptureGapMs)}ms`);
        const explorationStage = { navigation: 9, submission: 15, queue: 25, active: ACTIVE_STEP_COUNT }[campaign];
        const prefix = summary.observations.filter(({ stage }) => typeof stage === 'number' && stage < explorationStage);
        expect(prefix.length).toBeGreaterThan(0);
        expect(prefix.every(({ randomActions }) => randomActions === 0)).toBe(true);
        expect(summary.observations.at(-1)?.randomActions).toBe(30);
        if (held) await held.expectAbort();
        const afterA = await client.getMessages(chatA, { limit: 200 });
        const afterB = await client.getMessages(chatB, { limit: 200 });
        expect(afterB).toEqual(beforeB);
        expect(afterA.hasMore).toBe(false);
        expect(afterA.transcriptViewId).toBe(beforeA.transcriptViewId);
        expect(afterA.messages.slice(0, beforeA.messages.length)).toEqual(beforeA.messages);
        const ordinals = afterA.messages.map(row => row.ordinal);
        expect(ordinals).toEqual([...new Set(ordinals)].sort((left, right) => left - right));
        if (campaign === 'navigation') expect(afterA).toEqual(beforeA);
        const prompts = [...userContents(beforeA.messages), ...campaignPrompts[campaign]];
        expect(userContents(afterA.messages)).toEqual(prompts);
        const providerPrompts = prompts.map(prompt => plan.followUp && prompt === plan.followUp && plan.held
          ? `${plan.held}\n\n${prompt}` : prompt);
        const replies = providerPrompts.filter(prompt => plan.held === null || prompt !== plan.held).map(prompt => `echo:${prompt}`);
        expect(assistantContents(afterA.messages)).toEqual(replies);
        const requestedPrompts = fakeProviders.openAi.requests().map(request => request.lastUserText).sort();
        expect(requestedPrompts).toEqual([...providerPrompts, ...userContents(beforeB.messages)].sort());
        expect(fakeProviders.anthropic.requests()).toHaveLength(0);
        expect(fakeProviders.openAiResponses.diagnosticRequests()).toHaveLength(0);
        const acceptedTurns = summary.observations.at(-1)?.acceptedTurns as AcceptedTurn[];
        const submitted = userMessages(afterA.messages.slice(beforeA.messages.length))
          .filter(message => plan.held === null || message.content !== plan.held);
        const committedInputs = submitted.map(message => {
          const clientMessageId = message.metadata?.clientMessageId;
          if (!clientMessageId) throw new Error('Committed input is missing its submission identity');
          return { chatId: chatA, clientMessageId };
        });
        if (campaign === 'active') {
          expect(acceptedTurns).toEqual([]);
          const queued = await client.waitForCommittedUserInput(chatA, 'activeedited');
          const settled = await client.waitForEvent(
            (event): event is ChatMessagesMessage & { turnId: string } => event.type === 'chat-messages'
              && event.chatId === chatA && event.firstOrdinal > queued.lastOrdinal && typeof event.turnId === 'string',
            'the turn that answers the queued input');
          expectedTurns.push({ chatId: chatA, turnId: settled.turnId, outcome: 'finished' });
        } else {
          expect(acceptedTurns.map(({ chatId, clientMessageId }) => ({ chatId, clientMessageId }))).toEqual(committedInputs);
          expectedTurns.push(...acceptedTurns.map(turn => ({ ...turn, outcome: 'finished' as const })));
        }
        for (const { chatId, turnId, outcome } of expectedTurns) {
          expect(await client.waitForTurnTerminal(chatId, turnId)).toMatchObject({ type: 'agent-run-finished', outcome, exitCode: 0 });
        }
        for (const chatId of [chatA, chatB]) {
          const snapshot = await client.getChatSnapshot(chatId);
          expect(snapshot.chat.executorId ?? 'local').toBe(client.executorId);
          expect(snapshot.chat.projectPath).toBe(executionDirs.project);
          expect(snapshot.processingPhase).toBeNull();
          const { queue } = await client.getExecutionControl(chatId);
          expect(queue.entries).toEqual([]);
          expect(queue.pause).toBeNull();
        }
        if (campaign === 'active') {
          expect(draftsMatch(summary.observations.at(-1)?.drafts as Record<string, string> | undefined, { [chatA]: 'draftAlphaFinal', [chatB]: 'draftBravo' })).toBe(true);
        }
        expect(terminalOutcomesMatch(expectedTurns, client.events())).toBe(true);
        await writeFile(join(artifacts, 'assertions.json'), JSON.stringify({ passed: true, prompts, view: afterA.transcriptViewId }));
      } finally {
        held?.releaseEcho();
      }
    }, { projectRoots: 'separate' });
    await rm(artifacts, { recursive: true, force: true });
  } catch (error) {
    failureError = error;
    if (error instanceof BombadilRunError && error.summary) traceSummary = error.summary;
    failureMessage = redactSecrets((error instanceof Error ? error.message : String(error)).split('\nIntegration diagnostics:')[0]);
    try {
      await writeFile(join(artifacts, 'fixture-diagnostics.json'), redactSecrets(JSON.stringify({
        failure: failureMessage,
        fixture: fixtureDiagnostics?.(),
      }, null, 2)));
    } catch {
    }
  }
  try {
    const summaryFile = process.env.BOMBADIL_SUMMARY_FILE;
    if (summaryFile) {
      appendCampaignSummaryRecord(summaryFile, buildCampaignSummary({
        backend, campaign, instrument, viewport,
        durationMs: performance.now() - campaignStartedAt,
        summary: traceSummary,
        failure: failureMessage,
      }));
    }
  } catch (error) {
    summaryWriteError = error;
  }
  try {
    await rm(privateDirectory, { recursive: true, force: true });
  } catch (error) {
    cleanupError = error;
  }
  if (failureError !== undefined) throw failureError;
  if (summaryWriteError !== undefined) throw summaryWriteError;
  if (cleanupError !== undefined) throw cleanupError;
}
