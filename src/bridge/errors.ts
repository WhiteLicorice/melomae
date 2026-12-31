import type { CommandError } from "../bindings";

export function isCommandError(value: unknown): value is CommandError {
  return (
    typeof value === "object" &&
    value !== null &&
    "code" in value &&
    "message" in value &&
    typeof (value as { message: unknown }).message === "string" &&
    "detail" in value &&
    typeof (value as { detail: unknown }).detail === "string"
  );
}

export function toCommandError(
  caught: unknown,
  fallbackMessage: string,
): CommandError {
  if (isCommandError(caught)) {
    return caught;
  }
  return {
    code: "internal",
    message: fallbackMessage,
    detail: String(caught),
  };
}
