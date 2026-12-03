import { describe, expect, test } from "bun:test";
import type { ChatSessionDeletedWsMessage } from "../../../contract/ws-events.js";
import { withE2eFixture } from "../../support/e2e-fixture.js";
import { SpaDriver } from "../../support/spa-driver.js";

describe("Lightpanda Chat Map", () => {
  test("maps fork lineage, navigates chats, and preserves missing parents on mobile", async () => {
    await withE2eFixture("chat-map-lineage", async (fixture) => {
      const app = new SpaDriver(fixture.page, fixture.integration);
      await app.setViewport(1_440, 900);
      await app.open();
      await fixture.waitForSpaWebSocket();
      await app.startOpenAiDirectChat("chat-map-source");
      await app.waitForText("echo:chat-map-source");

      const source = (
        await fixture.integration.client.listChats()
      ).sessions.find(
        (entry) => entry.preview.firstMessage === "chat-map-source",
      );
      if (!source) throw new Error("Chat Map source chat was not listed.");

      await app.clickButton("Chat actions");
      await app.waitForMenuItemEnabled("Fork");
      await app.clickMenuItem("Fork");
      const forkId = await app.waitForSelectedChatChange(source.id);
      const fork = (await fixture.integration.client.listChats()).sessions.find(
        (entry) => entry.id === forkId,
      );
      expect(fork?.lineage).toMatchObject({
        sourceChatId: source.id,
        kind: "fork",
      });
      expect(Object.values(await app.workspaceChatsByWindow())).toEqual(
        expect.arrayContaining([source.id, forkId]),
      );

      await app.selectWorkspaceWindowSurface("Open Chat Map");
      await fixture.page.waitForSelector("[data-chat-map-panel]");
      const initialMap = await fixture.page.evaluate(
        ({ sourceId, childId }) => {
          const sourceLink = document.querySelector<HTMLAnchorElement>(
            `[data-chat-map-chat-id="${sourceId}"]`,
          );
          const childLink = document.querySelector<HTMLAnchorElement>(
            `[data-chat-map-chat-id="${childId}"]`,
          );
          const sourceNode = sourceLink?.closest<HTMLElement>(
            "[data-chat-map-node]",
          );
          const childNode = childLink?.closest<HTMLElement>(
            "[data-chat-map-node]",
          );
          return {
            sourceHref: sourceLink?.getAttribute("href") ?? null,
            childHref: childLink?.getAttribute("href") ?? null,
            childParentKey:
              childNode?.parentElement?.closest<HTMLElement>(
                "[data-chat-map-node]",
              )?.dataset.chatMapNode ?? null,
            childText: childNode?.textContent ?? "",
            sourceKey: sourceNode?.dataset.chatMapNode ?? null,
          };
        },
        { sourceId: source.id, childId: forkId },
      );
      expect(initialMap).toMatchObject({
        sourceHref: `/chat/${source.id}`,
        childHref: `/chat/${forkId}`,
        sourceKey: `chat:${source.id}`,
        childParentKey: `chat:${source.id}`,
      });
      expect(initialMap.childText).toContain("Fork");

      await fixture.page.evaluate((chatId) => {
        const link = document.querySelector<HTMLAnchorElement>(
          `[data-chat-map-chat-id="${chatId}"]`,
        );
        if (!link) throw new Error(`Missing Chat Map link for ${chatId}`);
        link.click();
      }, source.id);
      await app.waitForSelectedChat(source.id);

      // The fork's window hosts the Chat Map, while the source link focused the source's window.
      await app.selectWorkspaceWindowSurfaceById("singleton:chat-map");
      await fixture.page.waitForSelector("[data-chat-map-panel]");
      const deleteCursor = fixture.integration.client.markEvents();
      await fixture.integration.client.deleteChat(source.id);
      await fixture.integration.client.waitForEvent(
        (event): event is ChatSessionDeletedWsMessage =>
          event.type === "chat-session-deleted" && event.chatId === source.id,
        "Chat Map parent deletion",
        { afterIndex: deleteCursor },
      );
      // Deleting the selected chat focuses its neighbor and releases the hidden Map renderer.
      await app.waitForSelectedChat(forkId);
      await fixture.page.waitForFunction(
        () => document.querySelector("[data-chat-map-panel]") === null,
      );
      await app.selectWorkspaceWindowSurfaceById("singleton:chat-map");
      await fixture.page.waitForFunction(
        ({ parentId, childId }) => {
          const missing = document.querySelector<HTMLElement>(
            `[data-chat-map-missing-parent="${parentId}"]`,
          );
          const missingNode = missing?.closest<HTMLElement>(
            "[data-chat-map-node]",
          );
          const childNode = document
            .querySelector(`[data-chat-map-chat-id="${childId}"]`)
            ?.closest<HTMLElement>("[data-chat-map-node]");
          return (
            missingNode !== null &&
            childNode?.parentElement?.closest<HTMLElement>(
              "[data-chat-map-node]",
            ) === missingNode &&
            childNode?.textContent?.includes("Fork") === true
          );
        },
        { timeout: 20_000 },
        { parentId: source.id, childId: forkId },
      );

      const mapWindowId = await app.workspaceWindowIdForSurface("singleton:chat-map");
      await app.selectWorkspaceWindowSurfaceById(`chat-view:${mapWindowId}`);
      await app.setViewport(390, 844);
      await fixture.page.waitForSelector(
        'nav[aria-label="Workspace navigation"]',
      );
      await app.clickButton("Chat");
      await app.waitForButton("Settings");
      await app.clickButton("Settings");
      await app.waitForMenuItemEnabled("Open Chat Map");
      await app.clickMenuItem("Open Chat Map");
      await fixture.page.waitForSelector(
        '[data-chat-map-panel][data-presentation="mobile"]',
      );
      await app.waitForAriaLabel("Back");
      await app.waitForAriaLabel("Close view");
      expect(
        await fixture.page.$('nav[aria-label="Workspace navigation"]'),
      ).toBeNull();

      await app.clickButton("Close view");
      await fixture.page.waitForSelector(
        'nav[aria-label="Workspace navigation"]',
      );
      const mobileTabs = await fixture.page.$$eval(
        'nav[aria-label="Workspace navigation"] button',
        (buttons) => buttons.map((button) => button.textContent?.trim()),
      );
      expect(mobileTabs).toEqual(["Menu", "Chat", "Git", "Files", "Terminal"]);

      await app.waitForButton("Settings");
      await app.clickButton("Settings");
      await app.waitForMenuItemEnabled("Open Chat Map");
      await app.clickMenuItem("Open Chat Map");
      await fixture.page.waitForSelector(
        '[data-chat-map-panel][data-presentation="mobile"]',
      );
      await fixture.page.waitForSelector(
        `[data-chat-map-missing-parent="${source.id}"]`,
      );

      fixture.assertNoBrowserErrors();
    });
  });
});
