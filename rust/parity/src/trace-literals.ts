export type FixtureAliasKind = 'fixtureRoot' | 'terminalFence' | 'cliExecutable';

export interface FixtureTraceAlias {
  kind: FixtureAliasKind;
  literal: string;
  replacement: string;
}

export function fixtureAliasReplacer(aliases: readonly FixtureTraceAlias[] = []): (text: string) => string {
  const patterns = aliases.slice().sort((a, b) => b.literal.length - a.literal.length)
    .filter(({ literal }) => literal.length > 0)
    .map(({ kind, literal, replacement }) => {
      const escaped = literal.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
      // A root may prefix a child path, but not a differently named sibling.
      const ending = kind === 'fixtureRoot' ? '\\w.-' : '\\w./-';
      return { pattern: new RegExp(`(?<![\\w./-])${escaped}(?![${ending}])`, 'g'), replacement };
    });
  return text => patterns.reduce((value, { pattern, replacement }) => value.replace(pattern, () => replacement), text);
}
