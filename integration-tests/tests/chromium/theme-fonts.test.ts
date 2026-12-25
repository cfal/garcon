import { expect, test } from "bun:test";
import { writeFile } from "node:fs/promises";
import { join } from "node:path";
import { expect as browserExpect } from "playwright/test";
import { withChromiumFixture } from "../../support/chromium-fixture.js";
import { clickWorkspaceWindowAddAction } from "../../support/chromium-workspace.js";
import {
  expectFontSizeMenuFits,
  setTypography,
} from "../../support/typography.js";

test("independent fonts preserve an edited file and undo history", async () => {
  await withChromiumFixture(
    "retained editor typography",
    async ({ page, integration, assertNoBrowserErrors }) => {
      const filename = "typography.txt";
      await writeFile(
        join(integration.dirs.project, filename),
        "Synthetic retained document\n",
      );
      const chatId = integration.newChatId();
      const started = await integration.client.startDirectChat({
        chatId,
        content: "Synthetic typography fixture",
        projectPath: integration.dirs.project,
        agent: integration.directAgents.openAi,
      });
      await integration.client.waitForTurnTerminal(chatId, started.turnId);
      await page.goto(`${integration.garcon.baseUrl}/chat/${chatId}`);
      await page
        .locator("[data-file-tree-entry-text]")
        .filter({ hasText: filename })
        .click();
      const editor = page.locator(".cm-editor");
      const content = editor.locator(".cm-content");
      await browserExpect(content).toBeVisible();
      await editor.evaluate((element) =>
        element.setAttribute("data-retained-font-editor", "true"),
      );
      const originalFont = await content.evaluate(
        (element) => getComputedStyle(element).fontFamily,
      );
      await content.press("Control+Home");
      await page.keyboard.insertText("Unsaved ");
      await content.press("Shift+ArrowLeft");
      const selection = await page.evaluate(() =>
        window.getSelection()?.toString(),
      );
      await setTypography(page, { interfaceFont: "departure-mono" });
      expect(
        await content.evaluate(
          (element) => getComputedStyle(element).fontFamily,
        ),
      ).toBe(originalFont);
      await setTypography(page, { codeEditorFont: "departure-mono" });
      await browserExpect
        .poll(() =>
          content.evaluate((element) => getComputedStyle(element).fontFamily),
        )
        .toContain("Departure Mono");
      await browserExpect(editor).toHaveAttribute(
        "data-retained-font-editor",
        "true",
      );
      await browserExpect(content).toContainText(
        "Unsaved Synthetic retained document",
      );
      expect(await page.evaluate(() => window.getSelection()?.toString())).toBe(
        selection,
      );
      await setTypography(page, { codeEditorFontSize: "18" });
      await browserExpect(content).toHaveCSS("font-size", "18px");
      await setTypography(page, { interfaceFontSize: "20" });
      await browserExpect(content).toHaveCSS("font-size", "18px");
      await setTypography(page, { interfaceFont: "default" });
      expect(
        await page.evaluate(() => getComputedStyle(document.body).fontFamily),
      ).not.toContain("Departure Mono");
      await browserExpect
        .poll(() =>
          content.evaluate((element) => getComputedStyle(element).fontFamily),
        )
        .toContain("Departure Mono");
      await content.press("Control+z");
      await browserExpect(content).toHaveText("Synthetic retained document");
      await setTypography(page, { codeEditorFont: "default" });
      await browserExpect(content).toHaveCSS("font-family", originalFont);
      await browserExpect(editor).toHaveAttribute(
        "data-retained-font-editor",
        "true",
      );
      assertNoBrowserErrors();
    },
  );
}, 60_000);

test("standalone Markdown keeps its own typography while Interface and chat fonts change", async () => {
  await withChromiumFixture(
    "standalone Markdown typography",
    async ({ page, integration, assertNoBrowserErrors }) => {
      const filename = "typography.md";
      await writeFile(
        join(integration.dirs.project, filename),
        "Synthetic prose with `inline code`.\n\n```js\nconst example = 1;\n```\n",
      );
      const chatId = integration.newChatId();
      const started = await integration.client.startDirectChat({
        chatId,
        content: "Synthetic Markdown fixture",
        projectPath: integration.dirs.project,
        agent: integration.directAgents.openAi,
      });
      await integration.client.waitForTurnTerminal(chatId, started.turnId);
      await page.goto(`${integration.garcon.baseUrl}/chat/${chatId}`);
      await page
        .locator("[data-file-tree-entry-text]")
        .filter({ hasText: filename })
        .click();
      const viewer = page.locator(".markdown-viewer-content");
      await browserExpect(viewer).toBeVisible();
      await viewer.evaluate((element) =>
        element.setAttribute("data-retained-viewer", "true"),
      );
      const prose = viewer.locator(".markdown-body > div").first();
      const inline = prose.locator("code");
      const block = viewer.locator("pre code");
      const fonts = await Promise.all(
        [prose, inline, block].map((locator) =>
          locator.evaluate((element) => getComputedStyle(element).fontFamily),
        ),
      );
      await setTypography(page, { interfaceFont: "departure-mono" });
      await setTypography(page, { interfaceFontSize: "20" });
      await setTypography(page, { chatFeedFont: "departure-mono" });
      await setTypography(page, { chatFeedFontSize: "18" });
      await setTypography(page, { chatCodeFont: "departure-mono" });
      await setTypography(page, { chatCodeFontSize: "20" });
      for (const [index, locator] of [prose, inline, block].entries()) {
        await browserExpect(locator).toHaveCSS("font-family", fonts[index]);
        await browserExpect(locator).toHaveCSS("font-size", "12px");
      }
      await browserExpect(viewer).toHaveAttribute(
        "data-retained-viewer",
        "true",
      );
      await browserExpect(
        viewer.locator(".markdown-code-block > div"),
      ).toHaveCSS("font-family", /Departure Mono/);
      assertNoBrowserErrors();
    },
  );
}, 60_000);

test("terminal fonts update without clearing output or replacing the shell", async () => {
  await withChromiumFixture(
    "retained terminal typography",
    async ({ page, integration, assertNoBrowserErrors }) => {
      await page.goto(integration.garcon.baseUrl);
      await page.getByRole('dialog', { name: 'New Chat', exact: true })
        .getByRole('button', { name: 'Close', exact: true }).click();
      await clickWorkspaceWindowAddAction(page, "New Terminal");
      const terminal = page.locator(".xterm");
      const input = terminal.locator(".xterm-helper-textarea");
      await browserExpect(terminal).toBeVisible();
      await terminal.evaluate((element) =>
        element.setAttribute("data-retained-font-terminal", "true"),
      );
      await input.focus();
      await page.keyboard.type(
        'export FONT_TEST_VALUE=retained; printf "font-output-ready\\n"',
      );
      await page.keyboard.press("Enter");
      await browserExpect(terminal.locator(".xterm-screen")).toContainText(
        "font-output-ready",
      );
      const rows = terminal.locator(".xterm-rows");
      const originalFont = await rows.evaluate(
        (element) => getComputedStyle(element).fontFamily,
      );
      await setTypography(page, { interfaceFont: "departure-mono" });
      await browserExpect(rows).toHaveCSS("font-family", originalFont);
      await setTypography(page, { terminalFont: "departure-mono" });
      await browserExpect
        .poll(() =>
          rows.evaluate((element) => getComputedStyle(element).fontFamily),
        )
        .toContain("Departure Mono");
      await browserExpect(terminal).toHaveAttribute(
        "data-retained-font-terminal",
        "true",
      );
      await browserExpect(terminal.locator(".xterm-screen")).toContainText(
        "font-output-ready",
      );
      await input.focus();
      await page.keyboard.type('printf "shell-%s\\n" "$FONT_TEST_VALUE"');
      await page.keyboard.press("Enter");
      await browserExpect(terminal.locator(".xterm-screen")).toContainText(
        "shell-retained",
      );
      await setTypography(page, { terminalFont: "jetbrains-mono" });
      await browserExpect(rows).toHaveCSS(
        "font-family",
        /^"?JetBrains Mono"?,/,
      );
      expect(
        await page.evaluate(() =>
          [...document.fonts].some(
            (face) =>
              face.family.replaceAll(/["']/g, "") === "JetBrains Mono" &&
              face.status === "loaded",
          ),
        ),
      ).toBe(true);
      for (const [font, family] of [
        ["ibm-plex-mono", "IBM Plex Mono"],
        ["source-code-pro", "Source Code Pro"],
      ] as const) {
        await setTypography(page, { terminalFont: font });
        await browserExpect(rows).toHaveCSS("font-family", new RegExp(`^"?${family}"?,`));
        const facesReady = await page.evaluate(
          (family) => ["400", "700", "italic 400", "italic 700"].every(
            (style) => document.fonts.check(`${style} 16px "${family}"`),
          ),
          family,
        );
        expect(facesReady).toBe(true);
        await browserExpect(terminal).toHaveAttribute("data-retained-font-terminal", "true");
        await browserExpect(terminal.locator(".xterm-screen")).toContainText("shell-retained");
      }
      await setTypography(page, { terminalFont: "system-mono" });
      await browserExpect(rows).toHaveCSS(
        "font-family",
        /^ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas,/,
      );
      await browserExpect(terminal.locator(".xterm-screen")).toContainText(
        "shell-retained",
      );
      await setTypography(page, { terminalFontSize: "18" });
      await browserExpect(rows).toHaveCSS("font-size", "18px");
      await setTypography(page, { terminalFont: "default" });
      await browserExpect(rows).toHaveCSS("font-family", originalFont);
      await browserExpect(terminal).toHaveAttribute(
        "data-retained-font-terminal",
        "true",
      );
      await setTypography(page, { interfaceFontSize: "20" });
      for (const width of [1440, 320]) {
        await page.setViewportSize({ width, height: 900 });
        if (width < 640) {
          await page
            .getByRole("button", { name: "Terminal settings", exact: true })
            .click();
          await page
            .getByRole("combobox", { name: "Font size", exact: true })
            .click();
          const option = page.getByRole("option", {
            name: "13px (Default)",
            exact: true,
          });
          await browserExpect(option).toBeVisible();
          expect(
            await option.evaluate((element) => {
              const rect = element.getBoundingClientRect();
              return (
                element.scrollWidth <= element.clientWidth &&
                rect.left >= 0 &&
                rect.right <= innerWidth
              );
            }),
          ).toBe(true);
          await page.keyboard.press("Escape");
          await page.keyboard.press("Escape");
        } else {
          await page
            .locator('[data-workspace-window-active-surface^="terminal:"]')
            .getByRole("button", { name: "Window actions", exact: true })
            .click();
          await expectFontSizeMenuFits(page, "13px (Default)");
        }
      }
      assertNoBrowserErrors();
    },
    undefined,
    { serverEnvironment: { GARCON_TERMINAL_SHELL: "/bin/sh" } },
  );
}, 60_000);
