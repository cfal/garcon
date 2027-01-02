import { test } from 'bun:test';
import { withChromiumFixture, type ChromiumFixture, type ChromiumFixtureOptions } from '../support/chromium-fixture.js';
import { scenarios } from './catalog.js';
import { recordClip, recording } from './clip.js';

type Actions = () => Promise<void>;
type Journey = (fixture: ChromiumFixture, show: (actions: Actions) => Promise<void>) => Promise<void>;
type Configure = (run: (options: ChromiumFixtureOptions) => Promise<void>) => Promise<void>;

export function journey(id: string, run: Journey, configure: Configure = start => start({})): void {
  const scenario = scenarios.find(entry => entry.id === id);
  if (!scenario) throw new Error(`Unknown journey: ${id}`);
  const { title, viewport, backend = 'local' } = scenario;
  test(title, () => configure(options => withChromiumFixture(id, async fixture => {
    if (viewport) await fixture.page.setViewportSize(viewport);
    await run(fixture, actions => recording ? recordClip(fixture.page, scenario, actions) : actions());
  }, undefined, { ...options, executionBackend: backend })));
}
