export function seedLocalSettings(overrides: Record<string, unknown>): void {
  let storage: Storage;
  try {
    storage = globalThis.localStorage;
  } catch {
    return;
  }
  const key = 'pref_local_settings';
  try {
    const stored = JSON.parse(storage.getItem(key) ?? '{}');
    const snapshot = stored && typeof stored === 'object' && !Array.isArray(stored) ? stored : {};
    storage.setItem(key, JSON.stringify({ ...snapshot, ...overrides }));
  } catch {
    storage.setItem(key, JSON.stringify(overrides));
  }
}
