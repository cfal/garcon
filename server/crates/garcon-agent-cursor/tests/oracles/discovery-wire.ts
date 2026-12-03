import { getCursorAuthStatus } from '../../../../legacy/server-agents/cursor/src/agents/cursor/cursor-auth.ts';
import { getCursorModels } from '../../../../legacy/server-agents/cursor/src/agents/cursor/cursor-models.ts';

const [binary] = process.argv.slice(2);
if (!binary) throw new Error('Expected a synthetic CLI path');
const config = { binary: () => binary, apiKey: () => null };
const warnings: string[] = [];
const logger = {
  debug() {}, info() {}, error() {},
  warn(_: string, fields?: Record<string, unknown>) { warnings.push(String(fields?.error)); },
};
const auth = await getCursorAuthStatus(config);
const models = await getCursorModels(config, logger);
console.log(JSON.stringify({ auth, models, warnings }));
