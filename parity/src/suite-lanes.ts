export const laneBackends = {
  local: 'in-process',
  'controller-dials': 'remote-controller-dials',
  'worker-dials': 'remote-executor-dials',
} as const;

export type Lane = keyof typeof laneBackends;

export function parseLane(value: string): Lane {
  if (!Object.hasOwn(laneBackends, value)) throw new Error(`Unknown lane ${JSON.stringify(value)}.`);
  return value as Lane;
}
