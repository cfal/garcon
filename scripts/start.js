#!/usr/bin/env bun

// Starts the TypeScript reference server, which the comparison tooling still uses.
// Garcon itself runs as the native garcon-server binary.

import { isWebBuildCurrent } from './web-build-cache.js';

if (await isWebBuildCurrent()) {
  console.log('Web build is current; skipping rebuild.');
} else {
  await import('./build-web.js');
}
await import('../server/legacy/server/main.js');
