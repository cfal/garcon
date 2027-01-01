import {
  RUNTIME_TEMPLATE_VARIABLES,
  type RuntimeTemplateVariable,
  matchTemplateTokens,
  type TemplateTokenMatch,
} from "./template-tokens.js";

export const SNIPPET_TEMPLATE_MAX_LENGTH = 32_000;
export const SNIPPET_ARGUMENTS_MAX_LENGTH = 32_000;
export const SNIPPET_EXPANDED_MAX_LENGTH = 64_000;
const SNIPPET_SHORT_NAME_PATTERN = /^[a-z0-9][a-z0-9_-]{0,63}$/;

type SnippetTemplateVariable =
  "arguments" | "project_path" | RuntimeTemplateVariable;
export const SNIPPET_TEMPLATE_VARIABLES: readonly SnippetTemplateVariable[] = [
  "arguments",
  "project_path",
  ...RUNTIME_TEMPLATE_VARIABLES,
];

type SnippetTemplateTokenMatch = TemplateTokenMatch<SnippetTemplateVariable>;

export function* matchSnippetTemplateTokens(
  template: string,
): Generator<SnippetTemplateTokenMatch> {
  yield* matchTemplateTokens(template, SNIPPET_TEMPLATE_VARIABLES);
}

function snippetTemplateTokenSignature(template: string): string[] {
  return Array.from(
    matchSnippetTemplateTokens(template),
    (match) => `${match.escaped ? "escaped" : "active"}:${match.variable}`,
  );
}

export function hasSameSnippetTemplateTokenSignature(
  first: string,
  second: string,
): boolean {
  const firstSignature = snippetTemplateTokenSignature(first);
  const secondSignature = snippetTemplateTokenSignature(second);
  return (
    firstSignature.length === secondSignature.length &&
    firstSignature.every((entry, index) => entry === secondSignature[index])
  );
}

function snippetTemplateUsesVariable(
  template: string,
  variable: SnippetTemplateVariable,
): boolean {
  for (const match of matchSnippetTemplateTokens(template)) {
    if (!match.escaped && match.variable === variable) return true;
  }
  return false;
}

export function snippetTemplateUsesArguments(template: string): boolean {
  return snippetTemplateUsesVariable(template, "arguments");
}

export function snippetTemplateUsesProjectPath(template: string): boolean {
  return snippetTemplateUsesVariable(template, "project_path");
}

export function snippetTemplateUsesChatId(template: string): boolean {
  return snippetTemplateUsesVariable(template, "chat_id");
}

export type ScheduledSnippetExpansionContext = {
  type: "scheduled-prompt";
  target:
    | { type: "chat"; chatId: string }
    | { type: "new-chat"; projectPath: string; executorId?: string | null };
};

export type SnippetExpansionContext =
  | ScheduledSnippetExpansionContext
  | { type: "chat"; chatId: string }
  | {
      type: "new-chat";
      chatId: string;
      projectPath: string;
      executorId?: string | null;
    };

export type SnippetArgumentsInput =
  { type: "default" } | { type: "value"; value: string };

export function isSnippetShortName(value: unknown): value is string {
  return (
    typeof value === "string" &&
    SNIPPET_SHORT_NAME_PATTERN.test(value) &&
    !/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/u.test(
      value,
    )
  );
}
