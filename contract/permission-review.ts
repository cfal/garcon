import type { ApiProtocol } from "./api-providers.js";
import { isPermissionMode, type PermissionMode } from "./chat-modes.js";
import { isRecord } from "./json.js";

export type PermissionOperation =
  "switch" | "run" | "queue" | "settings" | "project";

export interface PermissionDestination {
  agentId: string;
  executorId: string;
  projectPath: string;
  model: string;
  apiProviderId: string | null;
  modelEndpointId: string | null;
  modelProtocol: ApiProtocol | null;
  providerRevision: number | null;
  permissionMode: PermissionMode;
}

export interface PermissionConfirmation {
  operation: PermissionOperation;
  chatId: string;
  requestId: string | null;
  agentOwnershipEpoch: string;
  source: PermissionDestination;
  target: PermissionDestination;
}

export interface PermissionReview {
  confirmation: PermissionConfirmation;
  supportedModes: PermissionMode[];
}

function nonempty(value: unknown): value is string {
  return typeof value === "string" && value.trim().length > 0;
}

function hasFields(
  value: unknown,
  fields: readonly string[],
): value is Record<string, unknown> {
  return (
    isRecord(value) &&
    Object.keys(value).length === fields.length &&
    fields.every((field) => Object.hasOwn(value, field))
  );
}

function isDestination(value: unknown): value is PermissionDestination {
  return (
    hasFields(value, [
      "agentId",
      "executorId",
      "projectPath",
      "model",
      "apiProviderId",
      "modelEndpointId",
      "modelProtocol",
      "providerRevision",
      "permissionMode",
    ]) &&
    nonempty(value.agentId) &&
    nonempty(value.executorId) &&
    nonempty(value.projectPath) &&
    typeof value.model === "string" &&
    (value.apiProviderId === null || nonempty(value.apiProviderId)) &&
    (value.modelEndpointId === null || nonempty(value.modelEndpointId)) &&
    (value.modelProtocol === null ||
      value.modelProtocol === "anthropic-messages" ||
      value.modelProtocol === "openai-compatible") &&
    (value.providerRevision === null ||
      Number.isSafeInteger(value.providerRevision)) &&
    isPermissionMode(value.permissionMode)
  );
}

function isConfirmation(value: unknown): value is PermissionConfirmation {
  return (
    hasFields(value, [
      "operation",
      "chatId",
      "requestId",
      "agentOwnershipEpoch",
      "source",
      "target",
    ]) &&
    (value.operation === "switch" ||
      value.operation === "run" ||
      value.operation === "queue" ||
      value.operation === "settings" ||
      value.operation === "project") &&
    nonempty(value.chatId) &&
    (value.requestId === null || nonempty(value.requestId)) &&
    nonempty(value.agentOwnershipEpoch) &&
    isDestination(value.source) &&
    isDestination(value.target)
  );
}

export function parsePermissionReview(value: unknown): PermissionReview | null {
  if (
    !hasFields(value, ["confirmation", "supportedModes"]) ||
    !isConfirmation(value.confirmation) ||
    !Array.isArray(value.supportedModes) ||
    !value.supportedModes.every(isPermissionMode)
  )
    return null;
  return {
    confirmation: value.confirmation,
    supportedModes: value.supportedModes,
  };
}

export function parsePermissionConfirmation(
  value: unknown,
): PermissionConfirmation | null {
  return isConfirmation(value) ? value : null;
}
