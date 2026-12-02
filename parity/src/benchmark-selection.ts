// Selects benchmark rows by name so a single workload can be measured with the shared driver.

export interface BenchmarkRow {
  name: string;
  clients: readonly number[];
}

export interface RowSelection {
  readonly filtered: boolean;
  readonly entries: readonly string[];
  selects(name: string, clients: number): boolean;
  selectsAny(rows: readonly BenchmarkRow[]): boolean;
}

interface Criterion {
  name: string;
  clients: number | undefined;
}

function parseEntry(entry: string): Criterion {
  const trimmed = entry.trim();
  const at = trimmed.lastIndexOf('@');
  const suffix = at < 0 ? '' : trimmed.slice(at + 1);
  if (at < 0 || !/^\d+$/.test(suffix)) return { name: trimmed.toLowerCase(), clients: undefined };
  return { name: trimmed.slice(0, at).trim().toLowerCase(), clients: Number(suffix) };
}

function matches(criterion: Criterion, name: string, clients: number): boolean {
  return criterion.name === name.toLowerCase() && (criterion.clients === undefined || criterion.clients === clients);
}

/**
 * Parses `--only` entries: an exact row name, case-insensitive, optionally
 * suffixed with `@<clients>`. An entry that matches no known row is refused,
 * so a misspelled name cannot produce an empty run that looks complete.
 */
export function parseRowSelection(entries: readonly string[] | undefined, known: readonly BenchmarkRow[]): RowSelection {
  const given = (entries ?? []).map((entry) => entry.trim()).filter(Boolean);
  const criteria = given.map(parseEntry);
  const unknown = given.filter((_, index) => !known.some((row) =>
    row.clients.some((clients) => matches(criteria[index]!, row.name, clients))));
  if (unknown.length) {
    const names = known.map((row) => `${row.name}@${row.clients.join('/')}`).join('; ');
    throw new Error(`--only matched no benchmark row: ${unknown.join(', ')}. Known rows: ${names}`);
  }
  const filtered = criteria.length > 0;
  const selects = (name: string, clients: number) => !filtered || criteria.some((criterion) => matches(criterion, name, clients));
  return {
    filtered,
    entries: given,
    selects,
    selectsAny: (rows) => rows.some((row) => row.clients.some((clients) => selects(row.name, clients))),
  };
}
