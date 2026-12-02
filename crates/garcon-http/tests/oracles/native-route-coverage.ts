if (Bun.version !== '1.4.3') throw new Error(`The route inventory uses Bun 1.4.3, got ${Bun.version}`);

process.env.GARCON_LOG_LEVEL = 'silent';

const { default: createAllRoutes } = await import('../../../../legacy/server/controller/routes/index.ts');

// Route construction does not call the services. Only the executor field is
// read eagerly; no handler is invoked and no workspace needs to exist.
const routes = createAllRoutes('/fixture/workspace', { executors: {} } as Parameters<typeof createAllRoutes>[1]);
const native = new Set(Bun.argv.slice(2));
const missing: string[] = [];
for (const [path, methods] of Object.entries(routes)) {
  for (const method of Object.keys(methods)) {
    const route = `${method} ${path}`;
    if (!native.delete(route)) missing.push(route);
  }
}
if (native.size > 0) throw new Error(`Unknown native routes: ${[...native].join(', ')}`);
if (missing.length > 0) throw new Error(`Routes missing from native: ${missing.join(', ')}`);
