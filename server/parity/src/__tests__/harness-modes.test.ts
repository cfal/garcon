import { expect, test } from 'bun:test';
import { executorLaunch } from '../../../../integration-tests/support/execution-backend.js';
import { controllerLaunch } from '../../../../integration-tests/support/garcon-process.js';

const root = '/checkout';

function withEnvironment(overrides: Record<string, string | undefined>, run: () => void): void {
  const previous = Object.fromEntries(Object.keys(overrides).map((key) => [key, process.env[key]]));
  const assign = (values: typeof overrides) => {
    for (const [key, value] of Object.entries(values)) {
      if (value === undefined) delete process.env[key];
      else process.env[key] = value;
    }
  };
  assign(overrides);
  try {
    run();
  } finally {
    assign(previous);
  }
}

test('controller selection resolves the original and Rust commands', () => {
  withEnvironment({
    GARCON_TEST_CONTROLLER: undefined,
    GARCON_TEST_RUST_CONTROLLER_BINARY: undefined,
  }, () => {
    expect(controllerLaunch(root)).toMatchObject({
      controller: 'original',
      command: [process.execPath, 'server/legacy/server/main.ts'],
    });
  });
  withEnvironment({
    GARCON_TEST_CONTROLLER: 'rust',
    GARCON_TEST_RUST_CONTROLLER_BINARY: undefined,
  }, () => {
    expect(controllerLaunch(root)).toMatchObject({
      controller: 'rust',
      command: ['/checkout/server/target/release/garcon-server'],
    });
    process.env.GARCON_TEST_RUST_CONTROLLER_BINARY = '/rust-controller';
    expect(controllerLaunch(root).command).toEqual(['/rust-controller']);
  });
  withEnvironment({ GARCON_TEST_CONTROLLER: 'invalid' }, () => {
    expect(() => controllerLaunch(root)).toThrow('Unknown controller: invalid');
  });
});

test('worker selection resolves the binary for serving and revealing credentials', () => {
  withEnvironment({ GARCON_TEST_WORKER: undefined, GARCON_TEST_RUST_EXECUTOR_BINARY: '/disabled' }, () => {
    expect(executorLaunch(root).command).toEqual([process.execPath, 'server/legacy/server/main.ts', 'executor']);
    process.env.GARCON_TEST_WORKER = 'original';
    expect(executorLaunch(root).command).toEqual([process.execPath, 'server/legacy/server/main.ts', 'executor']);
  });
  withEnvironment({ GARCON_TEST_WORKER: 'rust', GARCON_TEST_RUST_EXECUTOR_BINARY: undefined, GARCON_TEST_RUST_COMBINED_BINARY: undefined }, () => {
    expect(executorLaunch(root).command).toEqual(['/checkout/server/target/release/garcon-executor']);
    process.env.GARCON_TEST_RUST_EXECUTOR_BINARY = '/rust-executor';
    expect(executorLaunch(root).command).toEqual(['/rust-executor']);
    process.env.GARCON_TEST_RUST_COMBINED_BINARY = '/rust-combined';
    expect(executorLaunch(root).command).toEqual(['/rust-combined', 'executor']);
  });
  withEnvironment({ GARCON_TEST_WORKER: 'invalid' }, () => {
    expect(() => executorLaunch(root)).toThrow('Unknown worker: invalid');
  });
});
