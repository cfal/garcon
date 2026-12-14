import { stageRustTestWorker } from './rust-packaging.js';

const [profile = 'dev', ...extra] = Bun.argv.slice(2);
if (extra.length || !['dev', 'ci-test', 'release', 'dist'].includes(profile)) {
  throw new Error('Usage: bun scripts/stage-rust-test-worker.js [dev|ci-test|release|dist]');
}
await stageRustTestWorker(profile);
