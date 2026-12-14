import { accessSync, constants } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { buildSourceBinaries } from './rust-packaging.js';

const overrides = [process.env.GARCON_TEST_RUST_CONTROLLER_BINARY, process.env.GARCON_TEST_RUST_EXECUTOR_BINARY];
if (!overrides.some(Boolean)) await buildSourceBinaries();
const release = resolve(process.env.CARGO_TARGET_DIR ?? 'target', 'release');
const worker = process.platform === 'win32' ? 'garcon-monty-worker.exe' : 'garcon-monty-worker';
for (const directory of new Set(overrides.map(path => path ? dirname(resolve(path)) : release))) {
  accessSync(resolve(directory, worker), constants.X_OK);
}
