export function isCliConnectionOptions(value: unknown): boolean {
  if (typeof value !== 'object' || value === null) return false;
  const object = value as Record<string, unknown>;
  return typeof object.configDir === 'string'
    && (object.runtime === 'auto' || object.runtime === 'controller' || object.runtime === 'executor')
    && (object.serverUrl === undefined || typeof object.serverUrl === 'string');
}
