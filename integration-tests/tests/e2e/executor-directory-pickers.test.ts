import { expect, test } from 'bun:test';
import { mkdir } from 'node:fs/promises';
import { join } from 'node:path';
import type { PreamblesSnapshot } from '../../../contract/preambles.js';
import { withE2eFixture } from '../../support/e2e-fixture.js';
import { selectExecutor } from '../../support/executor-ui.js';
import { newMarkdownPreamble, openPreambleSettings, savePreamble } from '../../support/lightpanda-preambles.js';
import { SpaDriver } from '../../support/spa-driver.js';

test('scheduled chat and preamble directory pickers browse the selected worker', async () => {
  await withE2eFixture('remote-directory-pickers', async (fixture) => {
    const { client, executionDirs } = fixture.integration;
    const directory = join(executionDirs.project, 'worker-only');
    await mkdir(directory);
    const app = new SpaDriver(fixture.page, fixture.integration);
    await app.setViewport(1440, 1100);
    await app.open();
    await fixture.waitForSpaWebSocket();
    await app.clickButton('More actions');
    await app.clickMenuItem('Scheduled prompts');
    await app.waitForButtonEnabled('New');
    await app.clickButton('New');
    await app.waitForButtonEnabled('Destination');
    await app.clickButton('Destination');
    await selectExecutor(fixture.page, '[role="dialog"] [data-executor-picker]', 'Integration worker');
    await app.fill('#scheduled-project-path', executionDirs.project);
    const browsed = fixture.page.waitForResponse(response => new URL(response.url()).pathname === '/api/v1/files/browse'
      && new URL(response.url()).searchParams.get('executorId') === client.executorId);
    await fixture.page.$eval('#scheduled-project-path', element => (element as HTMLInputElement).focus());
    expect((await browsed).status()).toBe(200);
    await app.waitForText('worker-only');
    await fixture.page.$eval('[data-slot="directory-browser-dismiss"]', element => (element as HTMLElement).click());
    await app.clickButton('Close');
    await app.waitForButtonEnabled('Discard');
    await app.clickButton('Discard');
    await fixture.page.waitForFunction(() => document.querySelector('#scheduled-project-path') === null);

    await app.clickButton('More actions');
    await app.clickMenuItem('Prompts & scripts');
    await newMarkdownPreamble(fixture, app, 'Synthetic worker rules', 'Synthetic worker instructions');
    await openPreambleSettings(fixture);
    await fixture.page.$$eval('input[type="radio"][name="preamble-scope"]', elements => (elements[1] as HTMLInputElement).click());
    await app.clickButton('Add folder');
    await fixture.page.$eval('[data-slot="directory-browser-dismiss"]', element => (element as HTMLElement).click());
    await selectExecutor(fixture.page, '[role="dialog"] [data-executor-picker]', 'Integration worker');
    await app.fill('input[aria-label="Project path"]', executionDirs.project);
    const ruleBrowse = fixture.page.waitForResponse(response => new URL(response.url()).pathname === '/api/v1/files/browse'
      && new URL(response.url()).searchParams.get('executorId') === client.executorId);
    await app.clickButton('Browse project paths');
    expect((await ruleBrowse).status()).toBe(200);
    await app.waitForText('worker-only');
    await app.clickButton('worker-only');
    await fixture.page.$eval('[data-slot="directory-browser-dismiss"]', element => (element as HTMLElement).click());
    await savePreamble(app);
    await app.waitForText('Synthetic worker rules');
    const snapshot = await client.get<PreamblesSnapshot>('/api/v1/preambles');
    expect(snapshot.preambles.find(item => item.title === 'Synthetic worker rules')?.scope)
      .toEqual({ type: 'project-paths', rules: [{ executorId: client.executorId, projectPath: directory, includeNested: false }] });
    fixture.assertNoBrowserErrors();
  }, { executionBackend: 'remote-executor-dials', projectRoots: 'separate' });
}, 90_000);
