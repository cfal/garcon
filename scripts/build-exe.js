import { packageRust, packageRustStaticExecutor } from './rust-packaging.js';

async function run(args) {
  if (args.length === 0) await packageRust();
  else if (args.length === 1 && args[0] === '--static-executor') await packageRustStaticExecutor();
  else throw new Error('Use no options for the Rust bundle or --static-executor for the static executor.');
}

if (import.meta.main) {
  run(Bun.argv.slice(2)).catch((error) => {
    console.error(error.message ?? error);
    process.exit(1);
  });
}
