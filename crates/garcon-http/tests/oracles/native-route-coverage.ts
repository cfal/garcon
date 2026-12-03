if (Bun.version !== '1.4.3') throw new Error(`The route inventory uses Bun 1.4.3, got ${Bun.version}`);

process.env.GARCON_LOG_LEVEL = 'silent';

const { default: createAllRoutes } = await import('../../../../legacy/server/controller/routes/index.ts');

// Route construction does not call the services. Only the executor field is
// read eagerly; no handler is invoked and no workspace needs to exist.
const routes = createAllRoutes('/fixture/workspace', { executors: {} } as Parameters<typeof createAllRoutes>[1]);
const native = new Set(Bun.argv.slice(2));
// These two original discovery routes are deliberately absent from public Rust HTTP.
// The installed-route wire tests cover that absence and the private context separately.
const originalOnly = new Set(['GET /api/v1/cli/context', 'GET /api/v1/runtime']);
const missing: string[] = [];
for (const [path, methods] of Object.entries(routes)) {
  for (const method of Object.keys(methods)) {
    const route = `${method} ${path}`;
    if (originalOnly.delete(route)) continue;
    if (!native.delete(route)) missing.push(route);
  }
}
if (native.size > 0) throw new Error(`Unknown native routes: ${[...native].join(', ')}`);
if (missing.length > 0) throw new Error(`Routes missing from native: ${missing.join(', ')}`);
if (originalOnly.size > 0) throw new Error(`Original discovery routes missing from the reference: ${[...originalOnly].join(', ')}`);
