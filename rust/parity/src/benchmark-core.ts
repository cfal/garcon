export type CoreProfile = 'empty' | 'small' | 'large';

interface FixtureKey {
  configuration: string;
  round: number;
}

interface ScenarioKey {
  name: string;
  clients: number;
}

export interface CoreFallback extends FixtureKey {
  profile: CoreProfile;
  requests: number;
}

interface PreviousCore {
  metadata: unknown;
  processes: FixtureKey[];
  load: (FixtureKey & ScenarioKey)[];
  omissions: (FixtureKey & ScenarioKey)[];
  fallback: CoreFallback[];
}

export async function readPreviousBenchmark<T extends PreviousCore>(path: string, metadata: unknown,
  plan: readonly (ScenarioKey & { profile: CoreProfile })[], native: string): Promise<T> {
  const previous = await Bun.file(path).json() as T;
  if (JSON.stringify(previous.metadata) !== JSON.stringify(metadata)) throw new Error('Previous samples use a different method or build');

  const verified = new Set<string>();
  for (const { configuration, round, profile, requests } of previous.fallback ?? []) {
    if (configuration !== native) continue;
    if (requests !== 0) throw new Error(`Previous native core fixture used fallback (round ${round}, ${profile})`);
    verified.add(`${round}/${profile}`);
  }
  const requireProof = ({ round }: FixtureKey, profile: CoreProfile | undefined) => {
    if (!profile || !verified.has(`${round}/${profile}`)) {
      throw new Error(`Previous native core sample lacks a zero-fallback record (round ${round}, ${profile ?? 'unknown profile'})`);
    }
  };
  for (const row of previous.processes) {
    if (row.configuration === native) requireProof(row, 'empty');
  }
  for (const row of [...previous.load, ...previous.omissions]) {
    if (row.configuration !== native) continue;
    const scenario = plan.find(({ name, clients }) => name === row.name && clients === row.clients);
    requireProof(row, scenario?.profile);
  }
  return previous;
}
