import { test } from 'bun:test';
import { withChromiumFixture } from '../../support/chromium-fixture.js';
import {
  answerFirstQuestionAfterLaunch, approveLaterSelectionWithBypassOnce, reuseLaunchSelectionsAfterLaterQuestion,
} from '../../support/workflow-browser-scenarios.js';

test('a workflow with no launch inputs asks its first question in the run, and cancelling the form creates no run', async () => {
  await withChromiumFixture('workflow-first-question', async ({ page, integration }) => {
    await answerFirstQuestionAfterLaunch(page, integration);
  });
}, 180_000);

test('a later model selection is answered once and reuses the launch project and the submitted models', async () => {
  await withChromiumFixture('workflow-later-reuse', async ({ page, integration }) => {
    await reuseLaunchSelectionsAfterLaterQuestion(page, integration);
  });
}, 180_000);

test('a later selection that needs bypass is approved once and reused for the rest of the run', async () => {
  await withChromiumFixture('workflow-later-bypass', async ({ page, integration }) => {
    await approveLaterSelectionWithBypassOnce(page, integration);
  });
}, 180_000);
