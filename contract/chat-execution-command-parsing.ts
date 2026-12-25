import {
  parseAgentSettingsEnvelope,
  type AgentSettingsEnvelope,
} from "./agent-integration.js";
import type { ApiProtocol } from "./api-providers.js";
import type { NativeSessionStatus } from "./chat-command-contracts.js";
import { CommandRequestValidationError, requestRecord, requiredString } from "./command-request-validation.js";

export function parseNativeSessionStatus(value: unknown): NativeSessionStatus {
  const { availability, binding } = requestRecord(value);
  if (
    availability !== "present" &&
    availability !== "missing" &&
    availability !== "unknown"
  ) {
    throw new TypeError("Invalid native session availability");
  }
  if (binding === null && availability === "unknown")
    return { availability, binding };
  const record = requestRecord(binding);
  const ordinal = record.sessionOrdinal;
  if (
    typeof ordinal !== "number" ||
    !Number.isSafeInteger(ordinal) ||
    ordinal < 1
  ) {
    throw new TypeError("Invalid session ordinal");
  }
  return {
    availability,
    binding: {
      agentOwnershipEpoch: requiredString(record, "agentOwnershipEpoch"),
      transcriptViewId: requiredString(record, "transcriptViewId"),
      sessionOrdinal: ordinal,
    },
  };
}

export function optionalApiProtocol(
  value: unknown,
): ApiProtocol | null | undefined {
  if (value === undefined || value === null) return value;
  if (value === "anthropic-messages" || value === "openai-compatible")
    return value;
  throw new CommandRequestValidationError("modelProtocol is invalid");
}

function requiredAgentSettings(
  value: unknown,
  field: string,
): AgentSettingsEnvelope {
  const parsed = parseAgentSettingsEnvelope(value);
  if (!parsed) throw new CommandRequestValidationError(`${field} is invalid`);
  return parsed;
}

export function optionalAgentSettings(
  value: unknown,
  field: string,
): AgentSettingsEnvelope | undefined {
  if (value === undefined || value === null) return undefined;
  return requiredAgentSettings(value, field);
}
