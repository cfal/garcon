import { parseSelfHandoffRunCommandRequest } from "../self-handoff-contracts.js";
import { describe, expect, it } from "bun:test";
import {
  ASK_USER_QUESTION_MAX_ANSWERS,
  ASK_USER_QUESTION_MAX_SELECTED_OPTIONS,
  COMMAND_CORRELATION_ID_MAX_BYTES,
  QUEUE_ENTRY_ID_MAX_BYTES,
  CommandRequestValidationError,
  normalizeAskUserQuestionDecisionResponse,
  parseAgentRunCommandRequest,
  parseAgentHandoffCommandRequest,
  parseForkChatCommandRequest,
  parseForkRunCommandRequest,
  parsePermissionDecisionCommandRequest,
  parseQueueEntryCreateCommandRequest,
  parseQueueEntryMoveCommandRequest,
  parseQueueEntrySteerCommandRequest,
  parseQueueEntryReplaceCommandRequest,
  parseStartChatCommandRequest,
  parseSteerCommandRequest,
  parseProjectPathPatchRequest,
} from "../chat-command-contracts.ts";
import {
  CHAT_STOP_OUTCOMES,
  isAbortAcknowledged,
  isStopSatisfied,
} from "../chat-types.ts";

const CHAT_ID = "1783725900000000";
const SOURCE_CHAT_ID = "1783725900000001";
const TRANSCRIPT_VIEW_ID = "view-1";

function agentSettings(ownerId = "claude") {
  return { ownerId, schemaVersion: 1, values: {} };
}

describe("chat command request parsers", () => {
  it("preserves command identity and handoff fields when validating permission confirmations", () => {
    const source = {
      agentId: "codex",
      executorId: "local",
      projectPath: "/project",
      model: "fixture",
      permissionMode: "default",
      apiProviderId: null,
      modelEndpointId: null,
      modelProtocol: null,
      providerRevision: null,
    };
    const target = { ...source, permissionMode: "manualBypass" };
    const handoff = {
      target: {
        agentId: "codex",
        model: "fixture",
        permissionMode: "manualBypass",
      },
      expectedAgentOwnershipEpoch: "epoch",
    };
    const request = { chatId: CHAT_ID, clientRequestId: "request", handoff };
    const message = {
      ...request,
      clientMessageId: "message",
      transcriptViewId: "view",
    };
    const project = {
      chatId: CHAT_ID,
      projectPath: "/project",
      expectedProjectPath: "/old",
      expectedExecutorId: "local",
      expectedAgentOwnershipEpoch: "epoch",
    };
    for (const [parse, input, operation, requestId] of [
      [parseAgentHandoffCommandRequest, request, "switch", "request"],
      [
        parseAgentRunCommandRequest,
        { ...message, command: "go" },
        "run",
        "request",
      ],
      [
        parseQueueEntryCreateCommandRequest,
        { ...message, content: "go" },
        "queue",
        "message",
      ],
      [parseProjectPathPatchRequest, project, "project", null],
    ]) {
      const permissionConfirmation = {
        operation,
        chatId: CHAT_ID,
        requestId,
        agentOwnershipEpoch: "epoch",
        source,
        target,
      };
      const original = parse(input);
      expect(original).not.toHaveProperty("permissionConfirmation");
      expect(parse({ ...input, permissionConfirmation })).toStrictEqual({
        ...original,
        permissionConfirmation,
      });
      const malformed = {
        ...permissionConfirmation,
        target: { ...target, permissionMode: "invalid" },
      };
      for (const invalid of [null, {}, malformed]) {
        expect(() =>
          parse({ ...input, permissionConfirmation: invalid }),
        ).toThrow(CommandRequestValidationError);
      }
    }
  });

  it("requires a complete prompted fork source without execution overrides", () => {
    const expectedSource = {
      agentId: "codex",
      agentOwnershipEpoch: "epoch",
      transcriptViewId: "view",
      executorId: "local",
      projectPath: "/project",
      permissionMode: "plan",
      model: "fixture",
      apiProviderId: null,
      modelEndpointId: null,
      modelProtocol: null,
      providerRevision: null,
    };
    const run = {
      clientRequestId: "request",
      clientMessageId: "message",
      sourceChatId: SOURCE_CHAT_ID,
      chatId: CHAT_ID,
      command: "go",
      expectedSource,
    };
    expect(parseForkRunCommandRequest(run)).toStrictEqual(run);
    expect(() => parseSelfHandoffRunCommandRequest(run)).toThrow(
      CommandRequestValidationError,
    );
    const routed = {
      ...expectedSource,
      apiProviderId: "provider",
      modelEndpointId: "endpoint",
      modelProtocol: "openai-compatible",
      providerRevision: 2,
    };
    expect(
      parseForkRunCommandRequest({ ...run, expectedSource: routed })
        .expectedSource,
    ).toEqual(routed);
    for (const model of ["", " model "]) {
      const verbatim = { ...expectedSource, model };
      expect(
        parseForkRunCommandRequest({ ...run, expectedSource: verbatim })
          .expectedSource,
      ).toStrictEqual(verbatim);
    }
    for (const key of Object.keys(expectedSource)) {
      const incomplete = { ...expectedSource };
      delete incomplete[key];
      expect(() =>
        parseForkRunCommandRequest({ ...run, expectedSource: incomplete }),
      ).toThrow();
    }
    for (const invalid of [
      null,
      [],
      ...[
        { permissionMode: "unknown" },
        { executorId: "" },
        { agentId: " " },
        { modelProtocol: "bad" },
        { model: null },
        { model: 7 },
        { model: [] },
        { model: {} },
        { providerRevision: -1 },
        { providerRevision: 1.5 },
        { providerRevision: 2 ** 53 },
      ].map((patch) => ({ ...expectedSource, ...patch })),
    ]) {
      expect(() =>
        parseForkRunCommandRequest({ ...run, expectedSource: invalid }),
      ).toThrow();
    }
    for (const key of [
      "permissionMode",
      "thinkingMode",
      "agentSettings",
      "model",
      "apiProviderId",
      "modelEndpointId",
      "modelProtocol",
    ]) {
      expect(() =>
        parseForkRunCommandRequest({ ...run, [key]: null }),
      ).toThrow();
    }
  });

  it("requires the captured executor, ownership epoch and path for folder changes", () => {
    const input = {
      chatId: CHAT_ID,
      projectPath: "/next ",
      expectedExecutorId: "local",
      expectedAgentOwnershipEpoch: "epoch-1",
      expectedProjectPath: "/previous ",
    };
    expect(parseProjectPathPatchRequest(input)).toEqual(input);
    for (const key of [
      "expectedExecutorId",
      "expectedAgentOwnershipEpoch",
      "expectedProjectPath",
    ]) {
      expect(() =>
        parseProjectPathPatchRequest({ ...input, [key]: undefined }),
      ).toThrow();
      expect(() =>
        parseProjectPathPatchRequest({ ...input, [key]: "" }),
      ).toThrow();
      expect(() =>
        parseProjectPathPatchRequest({ ...input, [key]: "   " }),
      ).toThrow();
    }
    expect(() =>
      parseProjectPathPatchRequest({
        ...input,
        expectedExecutorId: "not-an-executor",
      }),
    ).toThrow();
  });
  it("parses a promptless handoff with explicit ownership and bounded request identity", () => {
    const input = {
      chatId: CHAT_ID,
      clientRequestId: "request-handoff",
      handoff: {
        expectedAgentOwnershipEpoch: "epoch-source",
        target: {
          executorId: "local",
          projectPath: "/destination ",
          agentId: "codex",
          model: "synthetic-model",
        },
      },
    };
    expect(parseAgentHandoffCommandRequest(input)).toMatchObject(input);
    expect(() =>
      parseAgentHandoffCommandRequest({ ...input, handoff: undefined }),
    ).toThrow("handoff is required");
    expect(() =>
      parseAgentHandoffCommandRequest({ ...input, chatId: "../invalid" }),
    ).toThrow();
    expect(() =>
      parseAgentHandoffCommandRequest({
        ...input,
        clientRequestId: "x".repeat(COMMAND_CORRELATION_ID_MAX_BYTES + 1),
      }),
    ).toThrow();
    expect(() =>
      parseAgentHandoffCommandRequest({
        ...input,
        handoff: { ...input.handoff, expectedAgentOwnershipEpoch: "" },
      }),
    ).toThrow();
  });
  it("classifies every Stop outcome by command satisfaction and provider acknowledgement", () => {
    expect(
      CHAT_STOP_OUTCOMES.map((outcome) => ({
        outcome,
        satisfied: isStopSatisfied(outcome),
        acknowledged: isAbortAcknowledged(outcome),
      })),
    ).toEqual([
      { outcome: "interrupt-requested", satisfied: true, acknowledged: true },
      { outcome: "already-idle", satisfied: true, acknowledged: false },
      { outcome: "failed", satisfied: false, acknowledged: false },
    ]);
  });

  it("normalizes start modes and tags once at the wire boundary", () => {
    const parsed = parseStartChatCommandRequest({
      origin: "interactive",
      clientRequestId: " request-1 ",
      clientMessageId: " message-1 ",
      chatId: CHAT_ID,
      agentId: "claude",
      projectPath: " /repo ",
      model: " opus ",
      permissionMode: "not-a-mode",
      thinkingMode: "not-a-mode",
      agentSettings: agentSettings(),
      command: " hello ",
      tags: ["Review Needed", "review-needed", " QA ", 42],
      parentChatId: SOURCE_CHAT_ID,
    });

    expect(parsed).toMatchObject({
      clientRequestId: "request-1",
      clientMessageId: "message-1",
      projectPath: " /repo ",
      model: "opus",
      permissionMode: "default",
      thinkingMode: "none",
      command: " hello ",
      tags: ["qa", "review-needed"],
      origin: "interactive",
      parentChatId: SOURCE_CHAT_ID,
    });
  });

  it("forwards optional chat Script permissions on start requests", () => {
    const input = {
      origin: "interactive",
      clientRequestId: "request-script-policy",
      clientMessageId: "message-script-policy",
      chatId: CHAT_ID,
      agentId: "claude",
      projectPath: "/repo",
      model: "opus",
      permissionMode: "default",
      thinkingMode: "none",
      agentSettings: agentSettings(),
      command: "hello",
    };
    expect(parseStartChatCommandRequest(input)).not.toHaveProperty(
      "chatScriptPermissions",
    );
    for (const chatScriptPermissions of [
      { mode: "executor" },
      { mode: "off" },
      { mode: "custom", rules: { read_chat: "deny" } },
    ]) {
      expect(
        parseStartChatCommandRequest({ ...input, chatScriptPermissions })
          .chatScriptPermissions,
      ).toEqual(chatScriptPermissions);
    }
    for (const chatScriptPermissions of [
      null,
      { mode: "global" },
      { mode: "custom", rules: { read_chat: "allow", imaginary: "deny" } },
    ]) {
      expect(() =>
        parseStartChatCommandRequest({ ...input, chatScriptPermissions }),
      ).toThrow("chatScriptPermissions is invalid");
    }
  });

  it("rejects blank start project paths without normalizing valid paths", () => {
    const input = {
      origin: "cli",
      clientRequestId: "request-path",
      clientMessageId: "message-path",
      chatId: CHAT_ID,
      agentId: "claude",
      projectPath: "/repo ",
      model: "opus",
      agentSettings: agentSettings(),
      command: "hello",
    };
    expect(parseStartChatCommandRequest(input).projectPath).toBe("/repo ");
    for (const projectPath of [undefined, null, "", " \t ", 42]) {
      expect(() =>
        parseStartChatCommandRequest({ ...input, projectPath }),
      ).toThrow("projectPath is required");
    }
  });

  it.each(["parentChat", "lineage"])(
    "rejects storage-shaped %s on start requests",
    (field) => {
      expect(() =>
        parseStartChatCommandRequest({
          origin: "cli",
          clientRequestId: "request-parent",
          clientMessageId: "message-parent",
          chatId: CHAT_ID,
          agentId: "claude",
          projectPath: "/repo",
          model: "opus",
          permissionMode: "default",
          thinkingMode: "none",
          agentSettings: agentSettings(),
          command: "hello",
          parentChatId: SOURCE_CHAT_ID,
          [field]: null,
        }),
      ).toThrow("Storage relationships are not supported; use parentChatId");

      expect(() =>
        parseStartChatCommandRequest({
          origin: "cli",
          clientRequestId: "request-parent-id",
          clientMessageId: "message-parent-id",
          chatId: CHAT_ID,
          agentId: "claude",
          projectPath: "/repo",
          model: "opus",
          permissionMode: "default",
          thinkingMode: "none",
          agentSettings: agentSettings(),
          command: "hello",
          parentChatId: "invalid",
        }),
      ).toThrow(
        "parentChatId must be a valid 16-digit Unix-microsecond timestamp",
      );
    },
  );

  it("accepts only public chat start origins", () => {
    const input = {
      origin: "cli",
      clientRequestId: "request-origin",
      clientMessageId: "message-origin",
      chatId: CHAT_ID,
      agentId: "claude",
      projectPath: "/repo",
      model: "opus",
      permissionMode: "default",
      thinkingMode: "none",
      agentSettings: agentSettings(),
      command: "hello",
    };

    expect(parseStartChatCommandRequest(input).origin).toBe("cli");
    for (const origin of [undefined, "scheduled", "agent-command", "other"]) {
      expect(() => parseStartChatCommandRequest({ ...input, origin })).toThrow(
        "origin must be interactive or cli",
      );
    }
  });

  it("preserves omitted resume overrides and normalizes additive tags", () => {
    const parsed = parseAgentRunCommandRequest({
      clientRequestId: "request-2",
      clientMessageId: "message-2",
      chatId: CHAT_ID,
      transcriptViewId: TRANSCRIPT_VIEW_ID,
      command: "continue",
      agentSettings: agentSettings(),
      model: "opus",
      expectedAgentId: "claude",
      expectedAgentOwnershipEpoch: "epoch-1",
      tagsToAdd: ["CLI", "cli", " Review "],
      permissionFallbackPolicy: "require-explicit-bypass",
    });

    expect(parsed.permissionMode).toBeUndefined();
    expect(parsed.thinkingMode).toBeUndefined();
    expect(parsed.agentSettings).toEqual(agentSettings());
    expect(parsed.expectedAgentId).toBe("claude");
    expect(parsed.expectedAgentOwnershipEpoch).toBe("epoch-1");
    expect(parsed.tagsToAdd).toEqual(["cli", "review"]);
    expect(parsed.permissionFallbackPolicy).toBe("require-explicit-bypass");
  });

  it("normalizes one-shot resend exclusions at the request boundary", () => {
    const parsed = parseAgentRunCommandRequest({
      clientRequestId: "request-resend",
      clientMessageId: "message-resend",
      chatId: CHAT_ID,
      transcriptViewId: TRANSCRIPT_VIEW_ID,
      command: "continue",
      excludedResendOrdinals: [3, 1, 3],
    });

    expect(parsed.excludedResendOrdinals).toEqual([1, 3]);
    expect(() =>
      parseAgentRunCommandRequest({
        ...parsed,
        excludedResendOrdinals: [0],
      }),
    ).toThrow("excludedResendOrdinals must contain positive integers");
  });

  it("parses one fenced handoff without flattening target execution settings", () => {
    const parsed = parseAgentRunCommandRequest({
      clientRequestId: "request-handoff",
      clientMessageId: "message-handoff",
      chatId: CHAT_ID,
      transcriptViewId: TRANSCRIPT_VIEW_ID,
      command: "continue elsewhere",
      permissionFallbackPolicy: "require-explicit-bypass",
      handoff: {
        expectedAgentOwnershipEpoch: "epoch-1",
        target: {
          agentId: "codex",
          model: "gpt-5.6-sol",
          apiProviderId: "openai",
          modelEndpointId: "responses",
          modelProtocol: "openai-compatible",
          permissionMode: "bypassPermissions",
          thinkingMode: "max",
          agentSettings: agentSettings("codex"),
        },
      },
    });

    expect(parsed).toMatchObject({
      handoff: {
        expectedAgentOwnershipEpoch: "epoch-1",
        target: {
          agentId: "codex",
          model: "gpt-5.6-sol",
          apiProviderId: "openai",
          modelEndpointId: "responses",
          modelProtocol: "openai-compatible",
          permissionMode: "bypassPermissions",
          thinkingMode: "max",
          agentSettings: agentSettings("codex"),
        },
      },
    });
    expect(parsed.model).toBeUndefined();
    expect(parsed.permissionMode).toBeUndefined();
  });

  it("rejects incomplete or contradictory handoff requests", () => {
    const base = {
      clientRequestId: "request-handoff-invalid",
      clientMessageId: "message-handoff-invalid",
      chatId: CHAT_ID,
      transcriptViewId: TRANSCRIPT_VIEW_ID,
      command: "continue elsewhere",
      handoff: {
        expectedAgentOwnershipEpoch: "epoch-1",
        target: {
          agentId: "codex",
          model: "gpt-5.6-sol",
          agentSettings: agentSettings("codex"),
        },
      },
    };

    expect(() =>
      parseAgentRunCommandRequest({
        ...base,
        handoff: { target: base.handoff.target },
      }),
    ).toThrow("expectedAgentOwnershipEpoch is required");
    expect(() =>
      parseAgentRunCommandRequest({
        ...base,
        handoff: {
          ...base.handoff,
          target: {
            ...base.handoff.target,
            agentSettings: agentSettings("claude"),
          },
        },
      }),
    ).toThrow(
      "handoff.target.agentSettings must be owned by handoff.target.agentId",
    );
    expect(() =>
      parseAgentRunCommandRequest({
        ...base,
        model: "flat-model",
      }),
    ).toThrow("handoff cannot be combined with same-agent execution overrides");
  });

  it("rejects partial routing and non-canonical explicit modes", () => {
    const base = {
      clientRequestId: "request-routing",
      clientMessageId: "message-routing",
      chatId: CHAT_ID,
      transcriptViewId: TRANSCRIPT_VIEW_ID,
      command: "continue",
    };
    expect(() =>
      parseAgentRunCommandRequest({ ...base, apiProviderId: "provider" }),
    ).toThrow("model is required with routing overrides");
    expect(() =>
      parseAgentRunCommandRequest({
        ...base,
        model: "opus",
        permissionMode: "unsafe",
      }),
    ).toThrow("permissionMode is invalid");
    expect(() =>
      parseAgentRunCommandRequest({
        ...base,
        model: "opus",
        thinkingMode: "think-hard",
      }),
    ).toThrow("thinkingMode is invalid");
    expect(() =>
      parseAgentRunCommandRequest({
        ...base,
        permissionFallbackPolicy: "inherit",
      }),
    ).toThrow("permissionFallbackPolicy is invalid");
  });

  it("requires distinct request and message identities for steering", () => {
    expect(
      parseSteerCommandRequest({
        clientRequestId: " request-steer ",
        clientMessageId: " message-steer ",
        chatId: CHAT_ID,
        transcriptViewId: TRANSCRIPT_VIEW_ID,
        content: " focus here ",
      }),
    ).toEqual({
      clientRequestId: "request-steer",
      clientMessageId: "message-steer",
      chatId: CHAT_ID,
      transcriptViewId: TRANSCRIPT_VIEW_ID,
      content: " focus here ",
    });
    expect(() =>
      parseSteerCommandRequest({
        clientRequestId: "request-steer",
        chatId: CHAT_ID,
        content: "focus here",
      }),
    ).toThrow(CommandRequestValidationError);
  });

  it("parses what a steer does when the turn cannot take it", () => {
    const steer = {
      clientRequestId: "request-steer-policy",
      clientMessageId: "message-steer-policy",
      chatId: CHAT_ID,
      transcriptViewId: TRANSCRIPT_VIEW_ID,
      content: "focus here",
    };
    expect(
      parseSteerCommandRequest({ ...steer, whenTurnUnavailable: "queue" })
        .whenTurnUnavailable,
    ).toBe("queue");
    expect(
      parseSteerCommandRequest({ ...steer, whenTurnUnavailable: "reject" })
        .whenTurnUnavailable,
    ).toBe("reject");
    expect(parseSteerCommandRequest(steer)).not.toHaveProperty(
      "whenTurnUnavailable",
    );
    expect(() =>
      parseSteerCommandRequest({ ...steer, whenTurnUnavailable: "wait" }),
    ).toThrow("whenTurnUnavailable must be reject or queue");
    expect(() =>
      parseSteerCommandRequest({
        ...steer,
        whenTurnUnavailable: "queue",
        userMessagePresentation: { origin: "cli", style: "info" },
      }),
    ).toThrow("cannot set userMessagePresentation");
  });

  it("validates presentation on run and steer requests", () => {
    const run = parseAgentRunCommandRequest({
      clientRequestId: "request-presentation",
      clientMessageId: "message-presentation",
      chatId: CHAT_ID,
      transcriptViewId: TRANSCRIPT_VIEW_ID,
      command: "continue",
      userMessagePresentation: {
        origin: "cli",
        style: "notice",
        title: "  Context  ",
      },
    });
    expect(run.userMessagePresentation).toEqual({
      origin: "cli",
      style: "notice",
      title: "Context",
    });
    expect(
      parseSteerCommandRequest({
        clientRequestId: "request-steer-presentation",
        clientMessageId: "message-steer-presentation",
        chatId: CHAT_ID,
        transcriptViewId: TRANSCRIPT_VIEW_ID,
        content: "stop here",
        userMessagePresentation: { origin: "cli", style: "info" },
      }).userMessagePresentation,
    ).toEqual({ origin: "cli", style: "info" });
    expect(() =>
      parseAgentRunCommandRequest({
        ...run,
        userMessagePresentation: {
          origin: "cli",
          style: "notice",
          extra: true,
        },
      }),
    ).toThrow("unsupported field");
  });

  it("parses queue steering with explicit entry concurrency preconditions", () => {
    expect(
      parseQueueEntrySteerCommandRequest({
        clientRequestId: " request-steer-queue ",
        chatId: CHAT_ID,
        transcriptViewId: TRANSCRIPT_VIEW_ID,
        entryId: " entry-1 ",
        expectedRevision: 2,
        expectedReorderRevision: 4,
      }),
    ).toEqual({
      clientRequestId: "request-steer-queue",
      chatId: CHAT_ID,
      transcriptViewId: TRANSCRIPT_VIEW_ID,
      entryId: "entry-1",
      expectedRevision: 2,
      expectedReorderRevision: 4,
    });
    expect(() =>
      parseQueueEntrySteerCommandRequest({
        clientRequestId: "request-steer-queue",
        chatId: CHAT_ID,
        transcriptViewId: TRANSCRIPT_VIEW_ID,
        entryId: "entry-1",
        expectedRevision: 0,
        expectedReorderRevision: 0,
      }),
    ).toThrow("expectedRevision must be a positive integer");
    expect(() =>
      parseQueueEntrySteerCommandRequest({
        clientRequestId: "request-steer-queue",
        chatId: CHAT_ID,
        transcriptViewId: TRANSCRIPT_VIEW_ID,
        entryId: "entry-1",
        expectedRevision: 1,
        expectedReorderRevision: -1,
      }),
    ).toThrow("expectedReorderRevision must be a non-negative integer");
  });

  it("bounds command correlation identities by UTF-8 byte length", () => {
    const base = {
      clientRequestId: "request-steer",
      clientMessageId: "message-steer",
      chatId: CHAT_ID,
      transcriptViewId: TRANSCRIPT_VIEW_ID,
      content: "focus here",
    };

    expect(
      parseSteerCommandRequest({
        ...base,
        clientRequestId: "x".repeat(COMMAND_CORRELATION_ID_MAX_BYTES),
      }).clientRequestId,
    ).toHaveLength(COMMAND_CORRELATION_ID_MAX_BYTES);
    expect(() =>
      parseSteerCommandRequest({
        ...base,
        clientRequestId: "x".repeat(COMMAND_CORRELATION_ID_MAX_BYTES + 1),
      }),
    ).toThrow(
      `clientRequestId must be at most ${COMMAND_CORRELATION_ID_MAX_BYTES} bytes`,
    );
    expect(() =>
      parseSteerCommandRequest({
        ...base,
        clientMessageId: "\u00e9".repeat(
          COMMAND_CORRELATION_ID_MAX_BYTES / 2 + 1,
        ),
      }),
    ).toThrow(
      `clientMessageId must be at most ${COMMAND_CORRELATION_ID_MAX_BYTES} bytes`,
    );
  });

  it("bounds queue entry identities by UTF-8 byte length", () => {
    const base = {
      clientRequestId: "request-steer-queue",
      chatId: CHAT_ID,
      transcriptViewId: TRANSCRIPT_VIEW_ID,
      expectedRevision: 1,
      expectedReorderRevision: 0,
    };

    expect(
      parseQueueEntrySteerCommandRequest({
        ...base,
        entryId: "x".repeat(QUEUE_ENTRY_ID_MAX_BYTES),
      }).entryId,
    ).toHaveLength(QUEUE_ENTRY_ID_MAX_BYTES);
    expect(() =>
      parseQueueEntrySteerCommandRequest({
        ...base,
        entryId: "x".repeat(QUEUE_ENTRY_ID_MAX_BYTES + 1),
      }),
    ).toThrow(`entryId must be at most ${QUEUE_ENTRY_ID_MAX_BYTES} bytes`);
    expect(() =>
      parseQueueEntrySteerCommandRequest({
        ...base,
        entryId: "\u00e9".repeat(QUEUE_ENTRY_ID_MAX_BYTES / 2 + 1),
      }),
    ).toThrow(`entryId must be at most ${QUEUE_ENTRY_ID_MAX_BYTES} bytes`);
  });

  it("rejects malformed command identities and fork cutoffs", () => {
    expect(() =>
      parseAgentRunCommandRequest({
        clientRequestId: "request-3",
        clientMessageId: "message-3",
        chatId: "not-a-chat-id",
        command: "continue",
        agentSettings: agentSettings(),
        model: "opus",
      }),
    ).toThrow("chatId must be a valid 16-digit Unix-microsecond timestamp");

    expect(() =>
      parseForkChatCommandRequest({
        sourceChatId: SOURCE_CHAT_ID,
        chatId: CHAT_ID,
        upToOrdinal: "2abc",
      }),
    ).toThrow("upToOrdinal must be a positive integer");

    expect(() =>
      parseForkChatCommandRequest({
        sourceChatId: SOURCE_CHAT_ID,
        chatId: CHAT_ID,
        transcriptViewId: TRANSCRIPT_VIEW_ID,
      }),
    ).toThrow("transcriptViewId requires upToOrdinal");

    expect(() =>
      parseForkChatCommandRequest({
        sourceChatId: SOURCE_CHAT_ID,
        chatId: CHAT_ID,
        upToOrdinal: 2,
      }),
    ).toThrow("upToOrdinal requires transcriptViewId");
  });

  it("carries handoff-fork consent on both fork request shapes", () => {
    const forkRun = {
      clientRequestId: "request-fork-run",
      clientMessageId: "message-fork-run",
      sourceChatId: SOURCE_CHAT_ID,
      chatId: CHAT_ID,
      command: "continue in fork",
    };

    expect(
      parseForkRunCommandRequest({ ...forkRun, allowHandoffFork: true }),
    ).toMatchObject({ allowHandoffFork: true });
    expect(
      parseForkChatCommandRequest({
        sourceChatId: SOURCE_CHAT_ID,
        chatId: CHAT_ID,
        allowHandoffFork: true,
      }),
    ).toMatchObject({ allowHandoffFork: true });
    expect(
      parseForkRunCommandRequest({ ...forkRun, allowHandoffFork: false }),
    ).not.toHaveProperty("allowHandoffFork");
    expect(() =>
      parseForkRunCommandRequest({ ...forkRun, allowHandoffFork: "yes" }),
    ).toThrow("allowHandoffFork must be a boolean");
  });

  it("carries an optional request identity on bare fork requests", () => {
    const fork = { sourceChatId: SOURCE_CHAT_ID, chatId: CHAT_ID };

    expect(
      parseForkChatCommandRequest({
        ...fork,
        clientRequestId: " request-fork ",
      }),
    ).toMatchObject({ clientRequestId: "request-fork" });
    expect(parseForkChatCommandRequest(fork)).not.toHaveProperty(
      "clientRequestId",
    );
    expect(() =>
      parseForkChatCommandRequest({ ...fork, clientRequestId: "" }),
    ).toThrow("clientRequestId is required");
    expect(() =>
      parseForkChatCommandRequest({
        ...fork,
        clientRequestId: "x".repeat(257),
      }),
    ).toThrow("clientRequestId must be at most 256 bytes");
  });

  it("accepts queued attachments with or without text and requires one of them", () => {
    const base = {
      clientRequestId: "request-queue-image",
      clientMessageId: "message-queue-image",
      chatId: CHAT_ID,
      transcriptViewId: TRANSCRIPT_VIEW_ID,
    };
    const images = [
      {
        data: "data:image/png;base64,AAAA",
        name: "screen.png",
        mimeType: "image/png",
      },
    ];

    expect(
      parseQueueEntryCreateCommandRequest({ ...base, content: "", images }),
    ).toEqual({
      ...base,
      content: "",
      images,
    });
    const expectations = {
      expectedModel: "notes",
      expectedAgentId: "shell",
      expectedAgentOwnershipEpoch: "owner-1",
    };
    expect(
      parseQueueEntryCreateCommandRequest({
        ...base,
        content: "note",
        ...expectations,
      }),
    ).toEqual({ ...base, content: "note", ...expectations });
    for (const field of Object.keys(expectations)) {
      expect(() =>
        parseQueueEntryCreateCommandRequest({
          ...base,
          content: "note",
          [field]: 42,
        }),
      ).toThrow();
    }
    expect(
      parseQueueEntryCreateCommandRequest({
        ...base,
        content: "caption",
        images,
      }).images,
    ).toEqual(images);
    expect(
      parseQueueEntryCreateCommandRequest({ ...base, content: "text only" }),
    ).not.toHaveProperty("images");
    expect(() =>
      parseQueueEntryCreateCommandRequest({ ...base, content: "  " }),
    ).toThrow("content or images are required");
    expect(() =>
      parseQueueEntryCreateCommandRequest({
        ...base,
        content: "",
        images: [{}],
      }),
    ).toThrow("attachment data is required");
    expect(() =>
      parseQueueEntryCreateCommandRequest({ ...base, images }),
    ).toThrow("content must be a string");
    expect(() =>
      parseQueueEntryCreateCommandRequest({ ...base, content: 42, images }),
    ).toThrow("content must be a string");
  });

  it("carries a queued handoff and rejects a malformed one", () => {
    const base = {
      clientRequestId: "request-queue-handoff",
      clientMessageId: "message-queue-handoff",
      chatId: CHAT_ID,
      transcriptViewId: TRANSCRIPT_VIEW_ID,
      content: "continue there",
    };
    const handoff = {
      target: { agentId: "codex", model: "synthetic-model" },
      expectedAgentOwnershipEpoch: "owner-1",
    };

    const destination = {
      agentId: "claude",
      executorId: "local",
      projectPath: "/synthetic/folder ",
    };
    for (const tailEntryId of [null, "queue-entry-1"]) {
      const expectedQueueDestination = { ...destination, tailEntryId };
      expect(
        parseQueueEntryCreateCommandRequest({
          ...base,
          handoff,
          expectedQueueDestination,
        }),
      ).toEqual({ ...base, handoff, expectedQueueDestination });
    }
    expect(() =>
      parseQueueEntryCreateCommandRequest({
        ...base,
        expectedQueueDestination: destination,
      }),
    ).toThrow("tailEntryId");
    expect(() =>
      parseQueueEntryCreateCommandRequest({
        ...base,
        expectedQueueDestination: {
          ...destination,
          tailEntryId: null,
          executorId: "bogus",
        },
      }),
    ).toThrow();
    expect(() =>
      parseQueueEntryCreateCommandRequest({
        ...base,
        handoff: { ...handoff, target: { agentId: "codex" } },
      }),
    ).toThrow();
  });

  it("defers empty replacement text to the queued entry it edits", () => {
    const base = {
      clientRequestId: "request-replace",
      chatId: CHAT_ID,
      entryId: "entry-1",
      expectedRevision: 1,
    };

    expect(
      parseQueueEntryReplaceCommandRequest({ ...base, content: "" }).content,
    ).toBe("");
    expect(() => parseQueueEntryReplaceCommandRequest({ ...base })).toThrow(
      "content must be a string",
    );
  });

  it("rejects malformed structured command fields", () => {
    expect(() =>
      parseQueueEntryReplaceCommandRequest({
        clientRequestId: "request-4",
        chatId: CHAT_ID,
        entryId: "entry-1",
        content: "replacement",
        expectedRevision: 0,
      }),
    ).toThrow("expectedRevision must be a positive integer");

    expect(() =>
      parsePermissionDecisionCommandRequest({
        clientRequestId: "request-5",
        chatId: CHAT_ID,
        permissionOccurrenceId: "occurrence-1",
        allow: "yes",
        alwaysAllow: false,
      }),
    ).toThrow("allow must be a boolean");
  });

  it("binds permission decisions to the exact transient occurrence", () => {
    const control = {
      serverInstanceId: "server-1",
      chatId: CHAT_ID,
      runId: "run-1",
      permissionOccurrenceId: "occurrence-1",
    };
    const request = {
      clientRequestId: "decision-1",
      chatId: CHAT_ID,
      permissionOccurrenceId: "occurrence-1",
      allow: true,
      alwaysAllow: false,
      control,
    };

    expect(parsePermissionDecisionCommandRequest(request).control).toEqual(
      control,
    );
    expect(() =>
      parsePermissionDecisionCommandRequest({
        ...request,
        permissionOccurrenceId: "occurrence-2",
      }),
    ).toThrow("control does not match");
    expect(() =>
      parsePermissionDecisionCommandRequest({
        ...request,
        control: { ...control, runId: "" },
      }),
    ).toThrow("control is invalid");
  });

  it("strictly normalizes bounded structured question answers", () => {
    const response = {
      type: "ask-user-question-response",
      outcome: "answered",
      answers: [
        {
          questionId: "question-1",
          selectedOptionIds: ["option-1", "option-2"],
        },
      ],
    };
    expect(normalizeAskUserQuestionDecisionResponse(response)).toEqual(
      response,
    );

    for (const invalid of [
      { ...response, extra: true },
      { ...response, answers: [{ ...response.answers[0], extra: true }] },
      {
        ...response,
        answers: [{ questionId: "", selectedOptionIds: ["option-1"] }],
      },
      {
        ...response,
        answers: [
          { questionId: "question-1", selectedOptionIds: ["same", "same"] },
        ],
      },
      {
        ...response,
        answers: Array.from(
          { length: ASK_USER_QUESTION_MAX_ANSWERS + 1 },
          (_, index) => ({
            questionId: `question-${index}`,
            selectedOptionIds: [],
          }),
        ),
      },
      {
        ...response,
        answers: [
          {
            questionId: "question-1",
            selectedOptionIds: Array.from(
              { length: ASK_USER_QUESTION_MAX_SELECTED_OPTIONS + 1 },
              (_, index) => `option-${index}`,
            ),
          },
        ],
      },
    ])
      expect(normalizeAskUserQuestionDecisionResponse(invalid)).toBeNull();
  });

  it.each([
    { kind: "text", selectedOptionIds: [] },
    { kind: "notes", selectedOptionIds: ["option-1"] },
  ])("parses exact $kind in permission requests", ({ selectedOptionIds }) => {
    const request = {
      clientRequestId: "decision-text",
      chatId: CHAT_ID,
      permissionOccurrenceId: "occurrence-1",
      allow: true,
      alwaysAllow: false,
      control: {
        serverInstanceId: "server-1",
        chatId: CHAT_ID,
        runId: "run-1",
        permissionOccurrenceId: "occurrence-1",
      },
      response: {
        type: "ask-user-question-response",
        outcome: "answered",
        answers: [
          {
            questionId: "question-1",
            selectedOptionIds,
            text: "  Exact text\nKeep whitespace.  ",
          },
        ],
      },
    };
    expect(parsePermissionDecisionCommandRequest(request).response).toEqual(
      request.response,
    );
    request.response.answers[0].text = "   ";
    expect(() => parsePermissionDecisionCommandRequest(request)).toThrow(
      CommandRequestValidationError,
    );
    expect(() => parsePermissionDecisionCommandRequest(request)).toThrow(
      "response contains an invalid structured answer",
    );
  });

  it("parses queue entry moves with explicit concurrency preconditions", () => {
    expect(
      parseQueueEntryMoveCommandRequest({
        clientRequestId: " request-move ",
        chatId: CHAT_ID,
        entryId: " entry-3 ",
        targetEntryId: " entry-1 ",
        placement: "before",
        expectedReorderRevision: 2,
        expectedSourceRevision: 3,
        expectedTargetRevision: 4,
      }),
    ).toEqual({
      clientRequestId: "request-move",
      chatId: CHAT_ID,
      entryId: "entry-3",
      targetEntryId: "entry-1",
      placement: "before",
      expectedReorderRevision: 2,
      expectedSourceRevision: 3,
      expectedTargetRevision: 4,
    });
  });

  it("rejects malformed queue entry moves", () => {
    const valid = {
      clientRequestId: "request-move",
      chatId: CHAT_ID,
      entryId: "entry-3",
      targetEntryId: "entry-1",
      placement: "after",
      expectedReorderRevision: 0,
      expectedSourceRevision: 1,
      expectedTargetRevision: 1,
    };

    expect(() =>
      parseQueueEntryMoveCommandRequest({
        ...valid,
        targetEntryId: valid.entryId,
      }),
    ).toThrow("entryId and targetEntryId must differ");
    expect(() =>
      parseQueueEntryMoveCommandRequest({
        ...valid,
        placement: "middle",
      }),
    ).toThrow("placement must be before or after");
    expect(() =>
      parseQueueEntryMoveCommandRequest({
        ...valid,
        expectedReorderRevision: -1,
      }),
    ).toThrow("expectedReorderRevision must be a non-negative integer");
    expect(() =>
      parseQueueEntryMoveCommandRequest({
        ...valid,
        expectedSourceRevision: 0,
      }),
    ).toThrow("expected source and target revisions must be positive integers");
    expect(() =>
      parseQueueEntryMoveCommandRequest({
        ...valid,
        expectedTargetRevision: 1.5,
      }),
    ).toThrow("expected source and target revisions must be positive integers");
  });

  it("uses one stable validation error type", () => {
    expect(() => parseStartChatCommandRequest(null)).toThrow(
      CommandRequestValidationError,
    );
  });
});
