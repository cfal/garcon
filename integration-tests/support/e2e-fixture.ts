import { mkdir, writeFile } from 'node:fs/promises';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import {
  connect,
  type Browser,
  type BrowserContext,
  type Page,
} from 'puppeteer-core';
import type { ServerWsMessage } from '../../contract/ws-events.js';
import {
  createIntegrationFixture,
  type IntegrationFixture,
  type IntegrationFixtureOptions,
} from './integration-fixture.js';
import { LightpandaProcess } from './lightpanda-process.js';
import { installLightpandaWorkspaceGeometry } from './lightpanda-workspace-geometry.js';
import { withTimeout } from './deferred.js';
import { requireCurrentWebBuild } from './web-build-gate.js';
import { consumeExpectedBrowserErrors, withExpectedConsoleErrors } from './browser-errors.js';

const REPO_ROOT = fileURLToPath(new URL('../..', import.meta.url));
const ARTIFACT_ROOT = join(REPO_ROOT, 'integration-tests', 'artifacts', 'e2e');

export class E2eFixture {
  readonly integration: IntegrationFixture;
  readonly lightpanda: LightpandaProcess;
  readonly browser: Browser;
  readonly context: BrowserContext;
  readonly page: Page;
  readonly #browserErrors: string[] = [];
  readonly #redactSensitiveDiagnostics: boolean;
  #disposed = false;

  private constructor(input: {
    integration: IntegrationFixture;
    lightpanda: LightpandaProcess;
    browser: Browser;
    context: BrowserContext;
    page: Page;
    redactSensitiveDiagnostics?: boolean;
  }) {
    this.integration = input.integration;
    this.lightpanda = input.lightpanda;
    this.browser = input.browser;
    this.context = input.context;
    this.page = input.page;
    this.#redactSensitiveDiagnostics = input.redactSensitiveDiagnostics === true;
    this.page.on('pageerror', (error) => this.#browserErrors.push(
      `pageerror: ${error instanceof Error ? error.message : String(error)}`,
    ));
    this.page.on('console', (message) => {
      if (message.type() === 'error') this.#browserErrors.push(`console.error: ${message.text()}`);
    });
  }

  static async create(options: IntegrationFixtureOptions = {}): Promise<E2eFixture> {
    await requireCurrentWebBuild();
    const integration = await createIntegrationFixture(options);
    let lightpanda: LightpandaProcess | null = null;
    let browser: Browser | null = null;
    let context: BrowserContext | null = null;
    try {
      lightpanda = await LightpandaProcess.start(integration.dirs.home);
      browser = await connect({ browserWSEndpoint: lightpanda.browserWsEndpoint });
      context = await browser.createBrowserContext();
      const page = await context.newPage();
      await installLightpandaWorkspaceGeometry(page);
      await page.evaluateOnNewDocument(({ authToken, wsPath }) => {
        if (location.hostname !== '127.0.0.1') return;
        if (location.hostname === '127.0.0.1' && authToken && !globalThis.localStorage.getItem('bearer-token')
          && !globalThis.localStorage.getItem('garcon.logout-epoch')) {
          globalThis.localStorage.setItem('bearer-token', JSON.stringify({ token: authToken, epoch: null }));
        }
        const localSettingsKey = 'pref_local_settings';
        try {
          const stored = JSON.parse(globalThis.localStorage.getItem(localSettingsKey) ?? '{}');
          const snapshot =
            stored && typeof stored === 'object' && !Array.isArray(stored) ? stored : {};
          if (typeof snapshot.allowDirectChats !== 'boolean' || !('composerInputMode' in snapshot)) {
            globalThis.localStorage.setItem(
              localSettingsKey,
              JSON.stringify({
                composerInputMode: 'source',
                ...snapshot,
                allowDirectChats: typeof snapshot.allowDirectChats === 'boolean' ? snapshot.allowDirectChats : true,
              }),
            );
          }
        } catch {
          globalThis.localStorage.setItem(
            localSettingsKey,
            JSON.stringify({ allowDirectChats: true, composerInputMode: 'source' }),
          );
        }
        const scope = globalThis as typeof globalThis & {
          __garconSpaWsOpenCount?: number;
          __garconSpaWsEvents?: unknown[];
        };
        const storageKey = '__garconSpaWsOpenCount';
        const NativeWebSocket = globalThis.WebSocket;
        scope.__garconSpaWsOpenCount = Number(globalThis.sessionStorage.getItem(storageKey)) || 0;
        scope.__garconSpaWsEvents = [];
        globalThis.WebSocket = new Proxy(NativeWebSocket, {
          construct(Target, args: ConstructorParameters<typeof WebSocket>) {
            const socket = new Target(...args);
            const url = new URL(String(args[0]), globalThis.location.href);
            if (url.pathname === wsPath) {
              socket.addEventListener('open', () => {
                scope.__garconSpaWsOpenCount = (scope.__garconSpaWsOpenCount ?? 0) + 1;
                globalThis.sessionStorage.setItem(
                  storageKey,
                  String(scope.__garconSpaWsOpenCount),
                );
              });
              socket.addEventListener('message', (event) => {
                try {
                  scope.__garconSpaWsEvents?.push(JSON.parse(String(event.data)));
                } catch {
                }
              });
            }
            return socket;
          },
        });
      }, { authToken: integration.garcon.authToken, wsPath: new URL(`${integration.garcon.baseUrl}/ws`).pathname });
      return new E2eFixture({
        integration,
        lightpanda,
        browser,
        context,
        page,
        redactSensitiveDiagnostics: options.redactSensitiveDiagnostics,
      });
    } catch (error) {
      await context?.close().catch(() => undefined);
      await browser?.close().catch(() => undefined);
      await lightpanda?.stop().catch(() => undefined);
      await integration.dispose().catch(() => undefined);
      throw error;
    }
  }

  get baseUrl(): string {
    return this.integration.garcon.baseUrl;
  }

  get browserErrors(): readonly string[] {
    return [...this.#browserErrors];
  }

  assertNoBrowserErrors(): void {
    if (this.#browserErrors.length > 0) {
      throw new Error(`Unexpected browser errors:\n${this.#browserErrors.join('\n')}`);
    }
  }

  consumeExpectedBrowserErrors(expected: readonly string[]): void {
    consumeExpectedBrowserErrors(this.#browserErrors, expected);
  }

  withExpectedConsoleErrors<T>(messages: readonly (string | RegExp)[], run: () => Promise<T>): Promise<T> {
    return withExpectedConsoleErrors(this.#browserErrors, messages, run);
  }

  async spaWebSocketConnectionCount(): Promise<number> {
    return await this.page.evaluate(() => {
      const scope = globalThis as typeof globalThis & {
        __garconSpaWsOpenCount?: number;
      };
      return scope.__garconSpaWsOpenCount ?? 0;
    });
  }

  async waitForSpaWebSocket(options: { afterConnectionCount?: number } = {}): Promise<void> {
    const requiredCount = options.afterConnectionCount === undefined
      ? 1
      : options.afterConnectionCount + 1;
    const wait = this.page.waitForFunction(
      (minimum) => {
        const scope = globalThis as typeof globalThis & {
          __garconSpaWsOpenCount?: number;
        };
        return (scope.__garconSpaWsOpenCount ?? 0) >= minimum;
      },
      { timeout: 10_000 },
      requiredCount,
    );
    await withTimeout(wait, 10_000, () => [
      'Timed out waiting for the SPA WebSocket connection.',
      this.integration.garcon.describeLogs(),
      this.lightpanda.describeLogs(),
    ].join('\n'));
  }

  async spaWebSocketEventCount(): Promise<number> {
    return await this.page.evaluate(() => {
      const scope = globalThis as typeof globalThis & {
        __garconSpaWsEvents?: unknown[];
      };
      return scope.__garconSpaWsEvents?.length ?? 0;
    });
  }

  async waitForSpaWebSocketEvent(input: {
    afterIndex: number;
    type: ServerWsMessage['type'];
    chatId?: string;
  }): Promise<void> {
    await this.page.waitForFunction(
      ({ afterIndex, type, chatId }) => {
        const scope = globalThis as typeof globalThis & {
          __garconSpaWsEvents?: unknown[];
        };
        return (scope.__garconSpaWsEvents ?? []).slice(afterIndex).some((event) => {
          if (!event || typeof event !== 'object' || Array.isArray(event)) return false;
          const record = event as Record<string, unknown>;
          return record.type === type && (chatId === undefined || record.chatId === chatId);
        });
      },
      { timeout: 20_000 },
      input,
    );
  }

  async writeDiagnostics(testName: string, error: unknown, phase: 'scenario' | 'disposal' = 'scenario'): Promise<string> {
    if (this.#redactSensitiveDiagnostics) {
      return this.integration.writeDiagnostics(`${testName}-${phase}`, error, ARTIFACT_ROOT);
    }
    const safeName = testName.replace(/[^a-z0-9_-]+/gi, '-').replace(/^-|-$/g, '').toLowerCase();
    const path = join(ARTIFACT_ROOT, `${safeName || 'e2e'}-${Date.now()}.json`);
    await mkdir(dirname(path), { recursive: true });
    const page = phase === 'scenario' ? this.page : undefined;
    const emptyPage = { html: null, semanticElements: [] };
    const pageSnapshot = page ? await page.evaluate(() => ({
      html: document.documentElement.outerHTML,
      semanticElements: [...document.querySelectorAll<HTMLElement>(
        'button, input, textarea, [role], [aria-label]',
      )].map((element) => ({
        tag: element.tagName.toLowerCase(),
        role: element.getAttribute('role'),
        name: element.getAttribute('aria-label') || element.textContent?.trim() || null,
        placeholder: element instanceof HTMLInputElement || element instanceof HTMLTextAreaElement
          ? element.placeholder || null
          : null,
        value: element instanceof HTMLInputElement || element instanceof HTMLTextAreaElement
          ? element.value
          : null,
        disabled: element instanceof HTMLButtonElement || element instanceof HTMLInputElement
          ? element.disabled
          : element.getAttribute('aria-disabled') === 'true',
      })),
    })).catch(() => emptyPage) : emptyPage;
    await writeFile(path, JSON.stringify({
      testName,
      phase,
      error: error instanceof Error
        ? { name: error.name, message: error.message, stack: error.stack }
        : String(error),
      url: page ? await page.evaluate(() => globalThis.location.href).catch(() => page.url()) : null,
      ...pageSnapshot,
      browserErrors: this.#browserErrors,
      lightpandaLogs: this.lightpanda.logs,
      integration: this.integration.diagnostics(),
    }, null, 2));
    return path;
  }

  async dispose(): Promise<void> {
    if (this.#disposed) return;
    this.#disposed = true;
    const errors: unknown[] = [];
    try {
      await this.page.close();
      await this.context.close();
      this.browser.disconnect();
    } catch (error) {
      errors.push(error);
    }
    try {
      await this.lightpanda.stop();
      this.lightpanda.assertNoUnexpectedExit();
    } catch (error) {
      errors.push(error);
    }
    try {
      await this.integration.dispose();
    } catch (error) {
      errors.push(error);
    }
    if (errors.length > 0) throw new AggregateError(errors, 'E2E fixture cleanup failed.');
  }
}

export async function withE2eFixture<T>(
  testName: string,
  run: (fixture: E2eFixture) => Promise<T>,
  options: IntegrationFixtureOptions = {},
): Promise<T> {
  const fixture = await E2eFixture.create(options);
  let scenarioFailed = false;
  try {
    const result = await run(fixture);
    fixture.assertNoBrowserErrors();
    return result;
  } catch (error) {
    scenarioFailed = true;
    try {
      const artifact = await fixture.writeDiagnostics(testName, error);
      if (error instanceof Error) error.message = `${error.message}\nE2E diagnostics: ${artifact}`;
    } catch {
      // An unavailable artifact must not replace the scenario error.
    }
    throw error;
  } finally {
    try {
      await fixture.dispose();
    } catch (disposeError) {
      if (scenarioFailed) {
        console.error(options.redactSensitiveDiagnostics ? 'E2E fixture cleanup failed.' : disposeError);
      } else {
        try {
          const artifact = await fixture.writeDiagnostics(testName, disposeError, 'disposal');
          console.error(`E2E disposal diagnostics: ${artifact}`);
        } catch {
          // The original cleanup exception is still the outcome.
        }
        throw disposeError;
      }
    }
  }
}
