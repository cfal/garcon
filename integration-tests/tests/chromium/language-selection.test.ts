import { test } from 'bun:test';
import { expect as browserExpect } from 'playwright/test';
import type { AuthStatusResponse } from '../../../contract/auth.js';
import { withChromiumFixture } from '../../support/chromium-fixture.js';

type Catalog = Readonly<Record<string, string>>;

async function catalog(locale: string): Promise<Catalog> {
  return await Bun.file(new URL(`../../../web/messages/${locale}.json`, import.meta.url)).json() as Catalog;
}

test('browser language, sign-in selection, reload and logout restore Automatic', async () => {
  await withChromiumFixture('language-selection', async ({ browser, integration, watchBrowserErrors, assertNoBrowserErrors }) => {
    const ja = await catalog('ja');
    const es = await catalog('es');
    const context = await browser.newContext({ locale: 'ja-JP', serviceWorkers: 'block' });
    watchBrowserErrors(context);
    const page = await context.newPage();
    page.setDefaultTimeout(20_000);
    page.setDefaultNavigationTimeout(20_000);
    await page.addInitScript(() => {
      new MutationObserver((_records, observer) => {
        const heading = document.querySelector('h1')?.textContent?.trim();
        if (!heading) return;
        const { dataset, lang } = document.documentElement;
        dataset.firstHeading = `${lang}: ${heading}`;
        observer.disconnect();
      }).observe(document, { childList: true, subtree: true, characterData: true });
    });
    const html = page.locator('html');
    try {
      const base = integration.garcon.baseUrl;
      await page.goto(`${base}/login`);
      await browserExpect(html).toHaveAttribute('data-first-heading', `ja: ${ja.auth_login_title}`);
      await browserExpect(page.getByRole('heading', { name: ja.auth_login_title, exact: true })).toBeVisible();

      await page.getByRole('button', { name: ja.settings_language, exact: true }).click();
      await browserExpect(page.getByRole('menuitemradio', { name: ja.settings_language_automatic, exact: true })).toBeChecked();
      const reloaded = page.waitForEvent('load');
      await page.getByRole('menuitemradio', { name: 'Español', exact: true }).click();
      await reloaded;
      await browserExpect(html).toHaveAttribute('data-first-heading', `es: ${es.auth_login_title}`);
      await browserExpect(page.getByRole('heading', { name: es.auth_login_title, exact: true })).toBeVisible();

      await page.getByRole('button', { name: es.settings_language, exact: true }).click();
      await browserExpect(page.getByRole('menuitemradio', { checked: true })).toHaveText('Español');
      await page.keyboard.press('Escape');
      await browserExpect(page.getByRole('menu')).toHaveCount(0);

      await page.getByLabel(es.auth_login_username, { exact: true }).fill(integration.garcon.credentials!.username);
      await page.getByLabel(es.auth_login_password, { exact: true }).fill(integration.garcon.credentials!.password);
      await page.getByRole('button', { name: es.auth_login_submit, exact: true }).click();
      const onboarding = page.getByRole('dialog');
      await browserExpect(onboarding.getByRole('heading', { name: es.onboarding_welcome_title, exact: true })).toBeVisible();
      await onboarding.getByRole('button', { name: es.common_close, exact: true }).click();
      await browserExpect(page.getByRole('dialog')).toHaveCount(0);
      await browserExpect(page.getByRole('button', { name: es.sidebar_actions_more, exact: true })).toBeVisible();

      await page.reload();
      await browserExpect(html).toHaveAttribute('lang', 'es');
      await browserExpect(page.getByRole('button', { name: es.sidebar_actions_more, exact: true })).toBeVisible();
      await browserExpect(page.getByRole('dialog')).toHaveCount(0);

      await page.getByRole('button', { name: es.sidebar_actions_more, exact: true }).click();
      await page.getByRole('menuitem', { name: es.settings_title, exact: true }).click();
      const settings = page.getByRole('dialog', { name: es.settings_title, exact: true });
      await settings.getByRole('tab', { name: es.settings_tab_authentication, exact: true }).click();
      await settings.getByRole('button', { name: es.auth_logout, exact: true }).click();
      await page.getByRole('dialog', { name: es.auth_logout_title, exact: true })
        .getByRole('button', { name: es.auth_logout, exact: true }).click();

      await browserExpect(html).toHaveAttribute('lang', 'ja');
      await browserExpect(page.getByRole('heading', { name: ja.auth_login_title, exact: true })).toBeVisible();
      await page.getByRole('button', { name: ja.settings_language, exact: true }).click();
      await browserExpect(page.getByRole('menuitemradio', { name: ja.settings_language_automatic, exact: true })).toBeChecked();
      assertNoBrowserErrors();
    } finally {
      await context.close();
    }
  });
}, 120_000);

test('first-run setup asks for the language before the account', async () => {
  await withChromiumFixture('setup-language', async ({ browser, integration, watchBrowserErrors, assertNoBrowserErrors }) => {
    const ja = await catalog('ja');
    const es = await catalog('es');
    const context = await browser.newContext({ locale: 'ja-JP', serviceWorkers: 'block' });
    watchBrowserErrors(context);
    await context.route('**/api/v1/auth/status', (route) => route.fulfill({
      json: { needsSetup: true, authDisabled: false, isAuthenticated: false } satisfies AuthStatusResponse,
    }));
    const page = await context.newPage();
    page.setDefaultTimeout(20_000);
    try {
      await page.goto(`${integration.garcon.baseUrl}/`);
      await browserExpect(page.getByRole('heading', { name: ja.auth_setup_title, exact: true })).toBeVisible();
      const automatic = page.getByRole('radio', { name: `${ja.settings_language_automatic} 日本語`, exact: true });
      await browserExpect(automatic).toBeChecked();

      const desktop = page.viewportSize()!;
      await page.setViewportSize({ width: 375, height: 500 });
      await page.mouse.move(180, 250);
      await page.mouse.wheel(0, 1_000);
      const next = page.getByRole('button', { name: ja.onboarding_continue, exact: true });
      await browserExpect(next).toBeInViewport({ ratio: 1 });
      await next.click();
      await browserExpect(page.getByRole('heading', { name: ja.auth_setup_account_title, exact: true })).toBeInViewport({ ratio: 1 });
      await page.getByRole('button', { name: ja.onboarding_back, exact: true }).click();
      await browserExpect(page.getByRole('heading', { name: ja.auth_setup_title, exact: true })).toBeInViewport({ ratio: 1 });
      await page.setViewportSize(desktop);

      await automatic.focus();
      await page.keyboard.press('ArrowUp');
      await browserExpect(page.getByRole('radio', { name: 'Español', exact: true })).toBeChecked();
      await browserExpect(page.getByRole('heading', { name: es.auth_setup_title, exact: true })).toBeVisible();
      await page.getByRole('button', { name: es.onboarding_continue, exact: true }).click();

      await browserExpect(page.locator('html')).toHaveAttribute('lang', 'es');
      await browserExpect(page.getByLabel(es.auth_login_username, { exact: true })).toBeVisible();
      await browserExpect(page.getByRole('radio')).toHaveCount(0);
      await page.getByRole('button', { name: es.onboarding_back, exact: true }).click();
      await browserExpect(page.getByRole('radio', { name: 'Español', exact: true })).toBeChecked();
      assertNoBrowserErrors();
    } finally {
      await context.close();
    }
  });
}, 60_000);
