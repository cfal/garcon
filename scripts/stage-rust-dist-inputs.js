import { chmod, copyFile, mkdir } from 'node:fs/promises';
import { join, resolve } from 'node:path';
import { bundleFiles, staticExecutorFiles } from './release-assets.js';
import { rustBundleBinaries, shippedRustProfile, stageIsolatedCli, staticBinaries } from './rust-packaging.js';

async function stageRustDistInputs(bundle, staticExecutor) {
  await bundleFiles(bundle);
  const staticFiles = await staticExecutorFiles(staticExecutor, 'musl');

  const hostDir = join('target', shippedRustProfile);
  const executorDir = join('dist', 'rust-static-executor');
  await mkdir(hostDir, { recursive: true });
  await mkdir(executorDir, { recursive: true });
  for (const name of rustBundleBinaries) {
    const destination = join(hostDir, name);
    await copyFile(join(bundle, 'bin', name), destination);
    await chmod(destination, 0o755);
  }
  await stageIsolatedCli(join(hostDir, 'garcon-cli'));
  for (const name of staticFiles) {
    const destination = join(executorDir, name);
    await copyFile(join(staticExecutor, name), destination);
    if (staticBinaries('musl').includes(name)) await chmod(destination, 0o755);
  }
  console.log('Verified the downloaded Linux bundle and static executor and staged their binaries.');
}

if (import.meta.main) {
  const [bundle, staticExecutor, ...extra] = Bun.argv.slice(2);
  if (!bundle || !staticExecutor || extra.length) {
    throw new Error('Usage: bun scripts/stage-rust-dist-inputs.js <bundle> <static-executor>');
  }
  await stageRustDistInputs(resolve(bundle), resolve(staticExecutor));
}
