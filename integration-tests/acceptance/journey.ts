import { test } from 'bun:test';
import { join } from 'node:path';
import { reportError, type AcceptanceResult } from './report.js';
import { scenarios } from './catalog.js';
import {
  recordChromiumActions, withChromiumFixture, type ChromiumFixture, type ChromiumFixtureOptions,
} from '../support/chromium-fixture.js';

const recording = process.env.GARCON_ACCEPTANCE_DIRECTORY;

export async function reviewPause(milliseconds: number): Promise<void> {
  if (recording) await Bun.sleep(milliseconds);
}

export async function reviewChapter(page: ChromiumFixture['page'], title: string, description: string): Promise<void> {
  if (recording) await page.screencast.showChapter(title, { description });
}

type Actions = () => Promise<void>;
type Journey = (fixture: ChromiumFixture, show: (actions: Actions) => Promise<void>) => Promise<void>;
type Configure = (run: (options: ChromiumFixtureOptions) => Promise<void>) => Promise<void>;

export function journey(id: string, run: Journey, configure: Configure = start => start({})): void {
  const entry = scenarios.find(entry => entry.id === id);
  if (!entry) throw new Error(`Unknown journey: ${id}`);
  const { title, expectation, viewport, backend = 'local' } = entry;
  test(title, async () => {
    const started = performance.now();
    const clip = id + '.webm';
    let validated = false;
    let browserVersion: string | null = null;
    let phase = 'setup';
    let failure: string | null = null;
    try {
      await configure(options => withChromiumFixture(id, async fixture => {
        browserVersion = fixture.browser.version();
        await fixture.page.setViewportSize(viewport);
        await run(fixture, async actions => {
          phase = 'opening the recording';
          const perform = async () => {
            phase = 'checking the expected outcome';
            await actions();
          };
          if (recording) await recordChromiumActions(fixture, {
            title, expectation, path: join(recording, clip), validated: () => { validated = true; },
          }, perform);
          else await perform();
          phase = 'checking the recording, browser errors and cleanup';
        });
        if (phase === 'setup') throw new Error('Journey did not run its actions');
      }, undefined, { ...options, executionBackend: backend }));
    } catch (error) {
      failure = reportError(error, phase);
      throw error;
    } finally {
      if (recording) {
        const result: AcceptanceResult = {
          id, title, expectation, viewport, backend, browserVersion,
          result: failure ? 'failed' : 'passed', durationMs: Math.round(performance.now() - started),
          clip: validated ? clip : null,
          error: failure,
        };
        await Bun.write(join(recording, id + '.json'), JSON.stringify(result)).catch(error => {
          if (!failure) throw error;
          console.error(error);
        });
      }
    }
  });
}
