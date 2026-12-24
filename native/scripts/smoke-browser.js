import { appendFile } from 'node:fs/promises';

await appendFile(process.env.GARCON_SMOKE_BROWSER_LOG, JSON.stringify(process.argv.slice(2)) + '\n');
