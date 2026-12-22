import { expect, it } from "bun:test";
import { ERROR_CODES, isErrorCode } from "../error-codes.js";

it("registers SETTINGS_RECOVERY_REQUIRED as a unique error code alongside SESSION_BUSY", () => {
  expect(isErrorCode("SETTINGS_RECOVERY_REQUIRED")).toBe(true);
  expect(isErrorCode("SESSION_BUSY")).toBe(true);
  expect(isErrorCode("settings_recovery_required")).toBe(false);
  expect(
    ERROR_CODES.filter((code) => code === "SETTINGS_RECOVERY_REQUIRED"),
  ).toHaveLength(1);
});
