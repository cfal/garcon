import { requireRustTestBinary } from '../integration-tests/support/rust-test-binary.js';
import { buildSourceBinaries } from './rust-packaging.js';
import { repoRoot } from './web-build-cache.js';

const controller = process.env.GARCON_TEST_RUST_CONTROLLER_BINARY;
const executor = process.env.GARCON_TEST_RUST_EXECUTOR_BINARY;
if (!controller && !executor) await buildSourceBinaries();
requireRustTestBinary(repoRoot, controller, 'garcon-controller');
requireRustTestBinary(repoRoot, executor, 'garcon-executor');
