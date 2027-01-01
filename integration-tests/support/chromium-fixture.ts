import { mkdir, rm, writeFile } from 'node:fs/promises';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { chromium, type Browser, type BrowserContext, type Page } from 'playwright';
import {
  createIntegrationFixture,
  type IntegrationFixture,
  type IntegrationFixtureOptions,
} from './integration-fixture.js';
import { withTimeout } from './deferred.js';
import { awaitFixtureSetup } from './fixture-setup.js';
import { requireCurrentWebBuild } from './web-build-gate.js';
import { captureBrowserErrors, consumeExpectedBrowserErrors, withExpectedConsoleErrors } from './browser-errors.js';
import { serveLocalTerminalFonts, serveLocalTerminalFontsOnNewContexts } from './local-terminal-fonts.js';

const REPO_ROOT = fileURLToPath(new URL('../..', import.meta.url));
const ARTIFACT_ROOT = join(REPO_ROOT, 'integration-tests', 'artifacts', 'chromium');
const FIXTURE_SETUP_TIMEOUT_MS = 25_000;
const SCENARIO_TIMEOUT_MS = 120_000;
const DIAGNOSTIC_TIMEOUT_MS = 8_000;
const BROWSER_DISPOSE_TIMEOUT_MS = 10_000;
const INTEGRATION_DISPOSE_TIMEOUT_MS = 30_000;

type MarkPhase = (phase: string) => void;

export interface ChromiumFixture {
  integration: IntegrationFixture;
  browser: Browser;
  context: BrowserContext;
  page: Page;
  browserErrors: string[];
  readonly failedResponses: readonly string[];
  assertNoBrowserErrors(): void;
  watchBrowserErrors(context: BrowserContext): void;
  consumeExpectedBrowserErrors(expected: readonly string[]): void;
  withExpectedConsoleErrors<T>(messages: readonly (string | RegExp)[], run: () => Promise<T>): Promise<T>;
}

export interface ChromiumFixtureOptions extends IntegrationFixtureOptions {
  classicScrollbars?: boolean;
  composerInputMode?: 'source' | 'formatted' | null;
  serviceWorkers?: 'allow' | 'block';
}

const fixturesOwningBrowsers = new WeakSet<ChromiumFixture>();

export async function launchChromiumBrowser(classicScrollbars = false): Promise<Browser> {
  const browser = await chromium.launch({ headless: true, ignoreDefaultArgs: classicScrollbars ? ['--hide-scrollbars'] : undefined });
  serveLocalTerminalFontsOnNewContexts(browser);
  return browser;
}

export async function closeChromiumBrowser(browser: Browser): Promise<void> {
  await withTimeout(
    browser.close(),
    BROWSER_DISPOSE_TIMEOUT_MS,
    () => 'Timed out closing the shared Chromium browser.',
  );
}

export async function authenticateChromiumContext(
  context: BrowserContext,
  integration: IntegrationFixture,
): Promise<void> {
  const authToken = integration.garcon.authToken;
  if (!authToken) throw new Error('Chromium fixture requires an authenticated controller.');
  await context.addInitScript((authToken) => {
    if (location.hostname === '127.0.0.1' && !globalThis.localStorage.getItem('bearer-token')
      && !globalThis.localStorage.getItem('garcon.logout-epoch')) {
      globalThis.localStorage.setItem('bearer-token', JSON.stringify({ token: authToken, epoch: null }));
    }
  }, authToken);
}

export async function createChromiumFixture(
  options: ChromiumFixtureOptions = {},
  sharedBrowser?: Browser,
): Promise<ChromiumFixture> {
  const { serviceWorkers = 'block', composerInputMode = 'source', classicScrollbars, ...integrationOptions } = options;
  await requireCurrentWebBuild();
  const integration = await createIntegrationFixture(integrationOptions);
  let browser: Browser | null = null;
  let context: BrowserContext | null = null;

  try {
    browser = sharedBrowser ?? (await launchChromiumBrowser(classicScrollbars));
    serveLocalTerminalFontsOnNewContexts(browser);
    context = await browser.newContext({
      viewport: { width: 1440, height: 900 },
      serviceWorkers,
    });
    await serveLocalTerminalFonts(context);
    await authenticateChromiumContext(context, integration);
    await context.addInitScript((composerInputMode) => {
      if (location.hostname !== '127.0.0.1') return;
      const key = 'pref_local_settings';
      const defaults = {
        allowDirectChats: true,
        ...(composerInputMode === null ? {} : { composerInputMode }),
      };
      try {
        const stored = JSON.parse(globalThis.localStorage.getItem(key) ?? '{}');
        const snapshot =
          stored && typeof stored === 'object' && !Array.isArray(stored) ? stored : {};
        globalThis.localStorage.setItem(
          key,
          JSON.stringify({ ...defaults, ...snapshot, allowDirectChats: true }),
        );
      } catch {
        globalThis.localStorage.setItem(key, JSON.stringify(defaults));
      }
    }, composerInputMode);

    const browserErrors: string[] = [];
    const watchedContexts = new WeakSet<BrowserContext>();
    const watchBrowserErrors = (context: BrowserContext) => {
      if (watchedContexts.has(context)) return;
      watchedContexts.add(context);
      captureBrowserErrors(context, browserErrors);
    };
    watchBrowserErrors(context);
    const page = await context.newPage();
    page.setDefaultTimeout(20_000);
    page.setDefaultNavigationTimeout(20_000);
    const failedResponses: string[] = [];
    page.on('response', (response) => {
      if (response.status() < 400) return;
      failedResponses.push(`${response.status()} ${response.request().method()} ${response.url()}`);
    });
    const fixture: ChromiumFixture = {
      integration,
      browser,
      context,
      page,
      browserErrors,
      failedResponses,
      watchBrowserErrors,
      consumeExpectedBrowserErrors: expected => consumeExpectedBrowserErrors(browserErrors, expected),
      withExpectedConsoleErrors: (messages, run) => withExpectedConsoleErrors(browserErrors, messages, run),
      assertNoBrowserErrors() {
        if (browserErrors.length > 0) {
          const responses = failedResponses.length > 0
            ? `\nFailed responses:\n${failedResponses.join('\n')}`
            : '';
          throw new Error(`Unexpected browser errors:\n${browserErrors.join('\n')}${responses}`);
        }
      },
    };
    if (sharedBrowser === undefined) fixturesOwningBrowsers.add(fixture);
    return fixture;
  } catch (error) {
    await context?.close().catch(() => undefined);
    if (sharedBrowser === undefined) await browser?.close().catch(() => undefined);
    await integration.dispose().catch(() => undefined);
    throw error;
  }
}

async function writeDiagnostics(
  testName: string,
  fixture: ChromiumFixture,
  error: unknown,
  details?: (fixture: ChromiumFixture) => Promise<unknown>,
): Promise<string> {
  const safeName = testName
    .replace(/[^a-z0-9_-]+/gi, '-')
    .replace(/^-|-$/g, '')
    .toLowerCase();
  const prefix = join(ARTIFACT_ROOT, `${safeName || 'chromium'}-${Date.now()}`);
  await mkdir(dirname(prefix), { recursive: true });
  await fixture.page
    .screenshot({ path: `${prefix}.png`, fullPage: true, timeout: 3_000 })
    .catch(() => undefined);
  const html = await withTimeout(
    fixture.page.content(),
    3_000,
    () => 'Timed out capturing Chromium page content.',
  ).catch(() => '');
  await writeFile(`${prefix}.html`, html).catch(() => undefined);
  await writeFile(
    `${prefix}.json`,
    JSON.stringify(
      {
        testName,
        error:
          error instanceof Error
            ? { name: error.name, message: error.message, stack: error.stack }
            : String(error),
        url: fixture.page.url(),
        browserErrors: fixture.browserErrors,
        failedResponses: fixture.failedResponses,
        details: await details?.(fixture).catch(() => null),
        integration: fixture.integration.diagnostics(),
      },
      null,
      2,
    ),
  );
  return `${prefix}.json`;
}

async function disposeChromiumFixture(fixture: ChromiumFixture): Promise<void> {
  const results = await Promise.allSettled([
    (async () => {
      const errors: unknown[] = [];
      try {
        await withTimeout(
          fixture.context.close(),
          BROWSER_DISPOSE_TIMEOUT_MS / 2,
          () => 'Timed out closing the Chromium context.',
        );
      } catch (error) {
        errors.push(error);
      }
      if (fixturesOwningBrowsers.delete(fixture)) {
        try {
          await withTimeout(
            fixture.browser.close(),
            BROWSER_DISPOSE_TIMEOUT_MS / 2,
            () => 'Timed out closing the Chromium browser.',
          );
        } catch (error) {
          errors.push(error);
        }
      }
      if (errors.length > 0) {
        throw new AggregateError(errors, 'Chromium browser cleanup failed.');
      }
    })(),
    withTimeout(
      fixture.integration.dispose(),
      INTEGRATION_DISPOSE_TIMEOUT_MS,
      () => 'Timed out closing the Garcon integration fixture.',
    ),
  ]);
  const errors = results
    .filter((result): result is PromiseRejectedResult => result.status === 'rejected')
    .map((result) => result.reason);
  if (errors.length > 0) throw new AggregateError(errors, 'Chromium fixture cleanup failed.');
}

export async function withChromiumFixture<T>(
  testName: string,
  run: (fixture: ChromiumFixture, markPhase: MarkPhase) => Promise<T>,
  diagnostics?: (fixture: ChromiumFixture) => Promise<unknown>,
  options: ChromiumFixtureOptions = {},
  sharedBrowser?: Browser,
): Promise<T> {
  const fixture = await awaitFixtureSetup(
    createChromiumFixture(options, sharedBrowser),
    disposeChromiumFixture,
    FIXTURE_SETUP_TIMEOUT_MS,
    () => `Chromium fixture setup timed out for ${testName}.`,
  );
  let failure: unknown;
  let phase = 'starting scenario';
  try {
    const result = await withTimeout(
      run(fixture, (nextPhase) => {
        phase = nextPhase;
      }),
      SCENARIO_TIMEOUT_MS,
      () => `Chromium scenario ${testName} timed out while ${phase}.`,
    );
    await finishRecording(fixture);
    fixture.assertNoBrowserErrors();
    return result;
  } catch (error) {
    failure = error;
    await finishRecording(fixture).catch(console.error);
    const artifact = await withTimeout(
      writeDiagnostics(testName, fixture, error, diagnostics),
      DIAGNOSTIC_TIMEOUT_MS,
      () => `Chromium diagnostics timed out for ${testName}.`,
    ).catch(() => null);
    if (artifact && error instanceof Error) {
      error.message = `${error.message}\nChromium diagnostics: ${artifact}`;
    }
    throw error;
  } finally {
    try {
      await disposeChromiumFixture(fixture);
    } catch (disposeError) {
      if (failure === undefined) throw disposeError;
      console.error(disposeError);
    }
  }
}

const recordings = new WeakMap<ChromiumFixture, () => Promise<void>>();
const finished = new WeakSet<ChromiumFixture>();

async function finishRecording(fixture: ChromiumFixture): Promise<void> {
  finished.add(fixture);
  const finish = recordings.get(fixture);
  recordings.delete(fixture);
  await finish?.();
}

export async function showRecordingActions(fixture: ChromiumFixture): Promise<void> {
  if (!recordings.has(fixture)) return;
  await fixture.page.screencast.showActions({
    cursor: 'pointer',
    duration: 950,
    style: {
      highlight: 'outline: 2px solid #147d75',
      title: 'font-size: 18px; max-width: 90vw; white-space: normal; overflow-wrap: anywhere',
    },
  });
}

export async function recordChromiumActions(
  fixture: ChromiumFixture,
  recording: { path: string; title: string; expectation: string; validated: () => void },
  run: () => Promise<void>,
): Promise<void> {
  const { page, browser } = fixture;
  const size = page.viewportSize();
  if (!size || finished.has(fixture) || recordings.has(fixture)) throw new Error('Invalid recording lifecycle');
  const cast = page.screencast;
  const started = performance.now();
  const start = cast.start({ path: recording.path, size });
  recordings.set(fixture, async () => {
    const elapsed = performance.now() - started;
    try {
      try {
        await withTimeout(start.then(() => cast.stop()), 30_000, () => 'Timed out stopping recorded video');
      } finally {
        await withTimeout(Promise.all([cast.hideActions(), cast.hideOverlays()]), 3000,
          () => 'Timed out removing recording overlays');
      }
      const { validateClip } = await import('../acceptance/clip.js');
      await validateClip(browser, recording.path, size, elapsed);
      recording.validated();
    } catch (error) {
      await withTimeout(rm(recording.path, { force: true }), 3000,
        () => 'Timed out removing invalid recording').catch(console.error);
      throw error;
    }
  });
  await start;
  if (finished.has(fixture)) return;
  await showRecordingActions(fixture);
  await cast.showChapter(recording.title, { description: recording.expectation, duration: 3500 });
  await run();
  await Bun.sleep(3000);
}
