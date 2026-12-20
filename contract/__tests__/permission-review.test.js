import { expect, it } from "bun:test";
import { isErrorCode } from "../error-codes.js";
import {
  parsePermissionConfirmation,
  parsePermissionReview,
} from "../permission-review.js";

const source = {
  agentId: "agent",
  executorId: "local",
  projectPath: "/project",
  model: "model",
  apiProviderId: null,
  modelEndpointId: null,
  modelProtocol: null,
  providerRevision: null,
  permissionMode: "plan",
};
const target = {
  ...source,
  apiProviderId: "provider",
  modelEndpointId: "endpoint",
  modelProtocol: "openai-compatible",
  providerRevision: 2,
  permissionMode: "acceptEdits",
};
const confirmation = {
  operation: "run",
  chatId: "chat",
  requestId: null,
  agentOwnershipEpoch: "epoch",
  source,
  target,
};
const review = { confirmation, supportedModes: ["plan", "acceptEdits"] };

it("recognizes permission reviews with explicit nullable fields", () => {
  expect(isErrorCode("PERMISSION_REVIEW_REQUIRED")).toBe(true);
  expect(parsePermissionReview(review)).toEqual(review);
});

it("rejects malformed evidence and unknown fields at each level", () => {
  const incomplete = { ...source };
  delete incomplete.modelProtocol;
  expect(parsePermissionReview({ ...review, extra: true })).toBeNull();
  expect(
    parsePermissionReview({ ...review, supportedModes: ["unknown"] }),
  ).toBeNull();
  expect(parsePermissionConfirmation(confirmation)).toEqual(confirmation);
  for (const change of [
    { extra: true },
    { operation: "fork" },
    { requestId: "" },
    { source: incomplete },
    { target: { ...target, extra: true } },
    { target: { ...target, projectPath: " " } },
    { target: { ...target, modelProtocol: "unknown" } },
    { target: { ...target, permissionMode: "unknown" } },
    { target: { ...target, providerRevision: 1.5 } },
    { target: { ...target, providerRevision: Number.MAX_SAFE_INTEGER + 1 } },
  ]) {
    const invalid = { ...confirmation, ...change };
    expect(parsePermissionConfirmation(invalid)).toBeNull();
    expect(
      parsePermissionReview({ ...review, confirmation: invalid }),
    ).toBeNull();
  }
});
