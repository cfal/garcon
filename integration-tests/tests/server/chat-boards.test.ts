import { describe, expect, test } from "bun:test";
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import type {
  ChatBoard,
  ChatBoardCatalog,
  ChatBoardMutationResponse,
  CreateChatBoardResponse,
} from "../../../contract/chat-boards.js";
import {
  normalizeChatTagConflictResponse,
  normalizeChatTagsMutationResponse,
  type ChatTagsMutationResponse,
} from "../../../contract/chat-tag-mutations.js";
import type {
  ChatBoardsInvalidatedMessage,
  ChatListRefreshRequestedMessage,
} from "../../../contract/ws-events.js";
import { GarconApiError } from "../../support/garcon-client.js";
import { withIntegrationFixture } from "../../support/integration-fixture.js";
import { restartWithSeededChats } from "../../support/persisted-chat.js";

const SOURCE_COLUMN_ID = "11111111-1111-4111-8111-111111111111";
const TARGET_COLUMN_ID = "22222222-2222-4222-8222-222222222222";

async function rejection(request: Promise<unknown>): Promise<GarconApiError> {
  try {
    await request;
  } catch (error) {
    if (error instanceof GarconApiError) return error;
    throw error;
  }
  throw new Error("Expected the request to fail");
}

describe("Chat Board server integration", () => {
  test("persists ordered boards and transitions tags with typed invalidations", async () => {
    await withIntegrationFixture("chat-boards", async (fixture) => {
      const observer = await fixture.connectObserver("chat-board-observer");
      const initial = await fixture.client.get<ChatBoardCatalog>(
        "/api/v1/chat-boards",
      );
      expect(initial).toEqual({ revision: 0, boards: [] });

      const createdCursor = observer.markEvents();
      const delivery = await fixture.client.post<CreateChatBoardResponse>(
        "/api/v1/chat-boards",
        { expectedRevision: 0, name: "Delivery" },
      );
      expect(
        await observer.waitForEvent(
          (event): event is ChatBoardsInvalidatedMessage =>
            event.type === "chat-boards-invalidated" &&
            event.revision === delivery.catalog.revision &&
            event.reason === "created",
          "Chat Board creation invalidation",
          { afterIndex: createdCursor },
        ),
      ).toMatchObject({ revision: 1, reason: "created" });

      const secondary = await fixture.client.post<CreateChatBoardResponse>(
        "/api/v1/chat-boards",
        { expectedRevision: delivery.catalog.revision, name: "By owner" },
      );
      const reordered = await fixture.client.put<ChatBoardMutationResponse>(
        "/api/v1/chat-boards/order",
        {
          expectedRevision: secondary.catalog.revision,
          orderedBoardIds: [secondary.boardId, delivery.boardId],
        },
      );
      const deliveryBoard: ChatBoard = {
        id: delivery.boardId,
        name: "Delivery",
        columns: [
          {
            id: SOURCE_COLUMN_ID,
            name: "Ready",
            match: "all",
            tags: ["ready"],
          },
          {
            id: TARGET_COLUMN_ID,
            name: "Review",
            match: "any",
            tags: ["review", "verify"],
          },
        ],
      };
      const updated = await fixture.client.put<ChatBoardMutationResponse>(
        "/api/v1/chat-boards",
        { expectedRevision: reordered.catalog.revision, board: deliveryBoard },
      );

      try {
        await fixture.client.put("/api/v1/chat-boards", {
          expectedRevision: reordered.catalog.revision,
          board: { ...deliveryBoard, name: "Stale overwrite" },
        });
        throw new Error("Expected stale board update to fail");
      } catch (error) {
        expect(error).toBeInstanceOf(GarconApiError);
        const conflict = error as GarconApiError;
        expect(conflict.status).toBe(409);
        expect(conflict.body).toMatchObject({
          errorCode: "CHAT_BOARD_REVISION_CONFLICT",
        });
      }

      const chatId = fixture.newChatId();
      const started = await fixture.client.startDirectChat({
        chatId,
        content: "Synthetic board integration prompt",
        projectPath: fixture.dirs.project,
        agent: fixture.directAgents.openAi,
      });
      await fixture.client.waitForTurnTerminal(chatId, started.turnId);
      expect(
        await fixture.client.patch<ChatTagsMutationResponse>(
          "/api/v1/chats/tags/delta",
          { chatId, addTags: ["ready"] },
        ),
      ).toMatchObject({ tags: ["ready"], addedTags: ["ready"] });

      const tagCursor = observer.markEvents();
      const transitioned = await fixture.client.post<ChatTagsMutationResponse>(
        "/api/v1/chats/tag-transition",
        {
          chatId,
          boardId: delivery.boardId,
          sourceColumnId: SOURCE_COLUMN_ID,
          target: {
            kind: "column",
            columnId: TARGET_COLUMN_ID,
            selectedTargetTags: ["review"],
          },
          expectedCatalogRevision: updated.catalog.revision,
          expectedTags: ["ready"],
        },
      );
      expect(transitioned).toMatchObject({
        tags: ["review"],
        addedTags: ["review"],
        removedTags: ["ready"],
      });
      await observer.waitForEvent(
        (event): event is ChatListRefreshRequestedMessage =>
          event.type === "chat-list-refresh-requested" &&
          event.reason === "tags-updated" &&
          event.chatId === chatId,
        "Chat Board tag refresh invalidation",
        { afterIndex: tagCursor },
      );
      expect(
        (await fixture.client.listChats()).sessions.find(
          (chat) => chat.id === chatId,
        )?.tags,
      ).toEqual(["review"]);

      const contextCursor = observer.markEvents();
      await fixture.client.patch<ChatTagsMutationResponse>(
        "/api/v1/chats/tags/delta",
        { chatId, addTags: ["context"] },
      );
      await observer.waitForEvent(
        (event): event is ChatListRefreshRequestedMessage =>
          event.type === "chat-list-refresh-requested" &&
          event.reason === "tags-updated" &&
          event.chatId === chatId,
        "Chat Board context tag invalidation",
        { afterIndex: contextCursor },
      );
      const noneCursor = observer.markEvents();
      const transitionedToNone = await fixture.client.post<ChatTagsMutationResponse>(
        "/api/v1/chats/tag-transition",
        {
          chatId,
          boardId: delivery.boardId,
          sourceColumnId: TARGET_COLUMN_ID,
          target: { kind: "none" },
          expectedCatalogRevision: updated.catalog.revision,
          expectedTags: ["context", "review"],
        },
      );
      expect(transitionedToNone).toMatchObject({
        tags: ["context"],
        addedTags: [],
        removedTags: ["review"],
      });
      await observer.waitForEvent(
        (event): event is ChatListRefreshRequestedMessage =>
          event.type === "chat-list-refresh-requested" &&
          event.reason === "tags-updated" &&
          event.chatId === chatId,
        "Chat Board None transition invalidation",
        { afterIndex: noneCursor },
      );
      expect(
        (await fixture.client.listChats()).sessions.find(
          (chat) => chat.id === chatId,
        )?.tags,
      ).toEqual(["context"]);

      await fixture.restartGarcon();
      const restored = await fixture.client.get<ChatBoardCatalog>(
        "/api/v1/chat-boards",
      );
      expect(restored.boards.map((board) => board.id)).toEqual([
        secondary.boardId,
        delivery.boardId,
      ]);
      expect(restored.boards[1]).toEqual(deliveryBoard);
      expect(
        (await fixture.client.listChats()).sessions.find(
          (chat) => chat.id === chatId,
        )?.tags,
      ).toEqual(["context"]);

      const removed = await fixture.client.delete<ChatBoardMutationResponse>(
        "/api/v1/chat-boards",
        { expectedRevision: restored.revision, boardId: delivery.boardId },
      );
      expect(removed.catalog.boards.map((board) => board.id)).toEqual([
        secondary.boardId,
      ]);
      expect(
        (await fixture.client.listChats()).sessions.find(
          (chat) => chat.id === chatId,
        )?.tags,
      ).toEqual(["context"]);
    });
  }, 60_000);

  test("compares and reports loaded non-canonical tags canonically", async () => {
    await withIntegrationFixture("chat-boards-stored-tags", async (fixture) => {
      const created = await fixture.client.post<CreateChatBoardResponse>(
        "/api/v1/chat-boards",
        { expectedRevision: 0, name: "Delivery" },
      );
      const board: ChatBoard = {
        id: created.boardId,
        name: "Delivery",
        columns: [
          { id: SOURCE_COLUMN_ID, name: "Ready", match: "all", tags: ["ready"] },
          { id: TARGET_COLUMN_ID, name: "Review", match: "any", tags: ["review", "verify"] },
        ],
      };
      const updated = await fixture.client.put<ChatBoardMutationResponse>(
        "/api/v1/chat-boards",
        { expectedRevision: created.catalog.revision, board },
      );
      const agent = fixture.directAgents.openAi;
      const seeded = (tags: string[]) => ({ agentId: agent.agentId, model: agent.provider.model, tags });
      const replaced = fixture.newChatId();
      const reduced = fixture.newChatId();
      const moved = fixture.newChatId();
      await restartWithSeededChats(fixture, {
        [replaced]: seeded(["zeta", "alpha"]),
        [reduced]: seeded(["ready", "ready"]),
        [moved]: seeded(["ready", "Context"]),
      });

      const conflict = await rejection(fixture.client.patch("/api/v1/chats/tags", {
        chatId: replaced,
        expectedTags: ["stale"],
        tags: ["review"],
      }));
      expect(conflict.status).toBe(409);
      expect(normalizeChatTagConflictResponse(conflict.body)).toMatchObject({
        currentTags: ["alpha", "zeta"],
      });
      expect(normalizeChatTagsMutationResponse(await fixture.client.patch("/api/v1/chats/tags", {
        chatId: replaced,
        expectedTags: ["alpha", "zeta"],
        tags: ["alpha", "review"],
      }))).toEqual({
        success: true,
        chatId: replaced,
        tags: ["alpha", "review"],
        addedTags: ["review"],
        removedTags: ["zeta"],
      });
      expect(normalizeChatTagsMutationResponse(await fixture.client.patch("/api/v1/chats/tags/delta", {
        chatId: reduced,
        removeTags: ["ready"],
      }))).toEqual({
        success: true,
        chatId: reduced,
        tags: [],
        addedTags: [],
        removedTags: ["ready"],
      });

      const transition = {
        chatId: moved,
        boardId: created.boardId,
        sourceColumnId: SOURCE_COLUMN_ID,
        target: { kind: "column", columnId: TARGET_COLUMN_ID, selectedTargetTags: ["review"] },
        expectedTags: ["context", "ready"],
      };
      const stale = await rejection(fixture.client.post("/api/v1/chats/tag-transition", {
        ...transition,
        expectedCatalogRevision: created.catalog.revision,
      }));
      expect(stale.status).toBe(409);
      expect(stale.body).toMatchObject({
        errorCode: "CHAT_BOARD_REVISION_CONFLICT",
        currentTags: ["context", "ready"],
      });
      expect(normalizeChatTagsMutationResponse(await fixture.client.post("/api/v1/chats/tag-transition", {
        ...transition,
        expectedCatalogRevision: updated.catalog.revision,
      }))).toEqual({
        success: true,
        chatId: moved,
        tags: ["context", "review"],
        addedTags: ["review"],
        removedTags: ["ready"],
      });

      const registry = JSON.parse(await readFile(join(fixture.dirs.workspace, "chats.json"), "utf8"));
      expect([replaced, reduced, moved].map((chatId) => registry.sessions[chatId].tags)).toEqual([
        ["alpha", "review"],
        [],
        ["context", "review"],
      ]);
    });
  }, 60_000);
});
