import { test } from 'bun:test';
import { expect as browserExpect } from 'playwright/test';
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
      const record = () => {
        const root = document.documentElement;
        const text = document.querySelector('h1')?.textContent?.trim();
        if (!text || root.dataset.signInHeading !== undefined) return;
        root.dataset.signInHeading = text;
        root.dataset.signInLang = root.lang;
      };
      new MutationObserver(record).observe(document, {
        childList: true,
        subtree: true,
        characterData: true,
        attributes: true,
        attributeFilter: ['lang'],
      });
      record();
    });
    const firstSignIn = () => page.evaluate(() => ({
      heading: document.documentElement.dataset.signInHeading ?? null,
      lang: document.documentElement.dataset.signInLang ?? null,
    }));
    try {
      const base = integration.garcon.baseUrl;
      await page.goto(`${base}/login`);
      await browserExpect.poll(async () => (await firstSignIn()).heading).toBe(ja.auth_login_title);
      await browserExpect.poll(async () => (await firstSignIn()).lang).toBe('ja');
      await browserExpect(page.locator('html')).toHaveAttribute('lang', 'ja');
      await browserExpect(page.getByRole('heading', { name: ja.auth_login_title, exact: true })).toBeVisible();

      const language = page.getByRole('combobox', { name: ja.settings_language, exact: true });
      await browserExpect(language).toHaveValue('auto');
      const reloaded = page.waitForEvent('load');
      await language.selectOption('es');
      await reloaded;
      await browserExpect.poll(async () => (await firstSignIn()).heading).toBe(es.auth_login_title);
      await browserExpect.poll(async () => (await firstSignIn()).lang).toBe('es');
      await browserExpect(page.locator('html')).toHaveAttribute('lang', 'es');
      await browserExpect(page.getByRole('heading', { name: es.auth_login_title, exact: true })).toBeVisible();

      await page.getByLabel(es.auth_login_username, { exact: true }).fill(integration.garcon.credentials!.username);
      await page.getByLabel(es.auth_login_password, { exact: true }).fill(integration.garcon.credentials!.password);
      await page.getByRole('button', { name: es.auth_login_submit, exact: true }).click();
      const onboarding = page.getByRole('dialog');
      await browserExpect(onboarding.getByRole('heading', { name: es.onboarding_welcome_title, exact: true })).toBeVisible();
      await onboarding.getByRole('button', { name: es.common_close, exact: true }).click();
      await browserExpect(page.getByRole('dialog')).toHaveCount(0);
      await browserExpect(page.getByRole('button', { name: es.sidebar_actions_more, exact: true })).toBeVisible();

      await page.reload();
      await browserExpect(page.locator('html')).toHaveAttribute('lang', 'es');
      await browserExpect(page.getByRole('button', { name: es.sidebar_actions_more, exact: true })).toBeVisible();
      await browserExpect(page.getByRole('dialog')).toHaveCount(0);

      await page.getByRole('button', { name: es.sidebar_actions_more, exact: true }).click();
      await page.getByRole('menuitem', { name: es.settings_title, exact: true }).click();
      const settings = page.getByRole('dialog', { name: es.settings_title, exact: true });
      await settings.getByRole('tab', { name: es.settings_tab_authentication, exact: true }).click();
      await settings.getByRole('button', { name: es.auth_logout, exact: true }).click();
      await page.getByRole('dialog', { name: es.auth_logout_title, exact: true })
        .getByRole('button', { name: es.auth_logout, exact: true }).click();

      await browserExpect(page.locator('html')).toHaveAttribute('lang', 'ja');
      await browserExpect(page.getByRole('heading', { name: ja.auth_login_title, exact: true })).toBeVisible();
      await browserExpect(page.getByRole('combobox', { name: ja.settings_language, exact: true })).toHaveValue('auto');
      assertNoBrowserErrors();
    } finally {
      await context.close();
    }
  });
}, 120_000);
