#!/usr/bin/env bun

import { isWebBuildCurrent, webBuildDir } from './web-build-cache.js';

async function prepareWebBuild() {
  if (await isWebBuildCurrent()) {
    console.log('Web build is current; skipping rebuild.');
  } else {
    await import('./build-web.js');
  }
}

if (process.env.GARCON_IMPLEMENTATION === 'rust') {
  const { rustLaunch, startRust } = await import('./rust-packaging.js');
  const launch = rustLaunch(Bun.argv.slice(2));
  if ((launch.binary === 'garcon-server' || launch.binary === 'garcon-controller')
    && !launch.env.GARCON_WEB_BUILD_DIR) {
    await prepareWebBuild();
    launch.env = { ...launch.env, GARCON_WEB_BUILD_DIR: webBuildDir };
  }
  process.exitCode = await startRust(launch);
} else {
  await prepareWebBuild();
  await import('../server/main.js');
}
