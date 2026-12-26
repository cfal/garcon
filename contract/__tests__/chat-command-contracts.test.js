import { parseSelfHandoffRunCommandRequest } from "../self-handoff-contracts.js";
import { describe, expect, it } from "bun:test";
import { parseForkRunCommandRequest, parseSteerCommandRequest } from "../chat-command-contracts.ts";
import { CommandRequestValidationError } from "../command-request-validation.js";
import { normalizeAskUserQuestionDecisionResponse } from "../ask-user-question-response.js";
import { CHAT_STOP_OUTCOMES, isAbortAcknowledged, isStopSatisfied } from "../chat-stop.js";

const ASK_USER_QUESTION_MAX_ANSWERS = 100;
const ASK_USER_QUESTION_MAX_SELECTED_OPTIONS = 100;
const COMMAND_CORRELATION_ID_MAX_BYTES = 256;
const CHAT_ID = "1783725900000000";
const SOURCE_CHAT_ID = "1783725900000001";
const TRANSCRIPT_VIEW_ID = "view-1";

describe("chat command request parsers", () => {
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

  it("validates presentation on steer requests", () => {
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
      parseSteerCommandRequest({
        clientRequestId: "request-steer-reply-from",
        clientMessageId: "message-steer-reply-from",
        chatId: CHAT_ID,
        transcriptViewId: TRANSCRIPT_VIEW_ID,
        content: "stop here",
        userMessagePresentation: { origin: "cli", replyFrom: CHAT_ID },
      }),
    ).toThrow("unsupported field: replyFrom");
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

  it("carries handoff-fork consent on prompted forks", () => {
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
      parseForkRunCommandRequest({ ...forkRun, allowHandoffFork: false }),
    ).not.toHaveProperty("allowHandoffFork");
    expect(() =>
      parseForkRunCommandRequest({ ...forkRun, allowHandoffFork: "yes" }),
    ).toThrow("allowHandoffFork must be a boolean");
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
});
