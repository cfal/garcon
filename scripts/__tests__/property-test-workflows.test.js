import { expect, test } from 'bun:test';
import { readFileSync, readdirSync } from 'node:fs';
import { resolve } from 'node:path';

const root = resolve(import.meta.dir, '../..');
const read = path => readFileSync(resolve(root, path), 'utf8');
const workflow = name => Bun.YAML.parse(read(`.github/workflows/${name}.yml`));

test.each(['rust-parity', 'rust-windows', 'rust-macos', 'rust-coverage'])(
  '%s fixes the property-test seed for every job',
  name => {
    const seed = workflow(name).env?.PROPTEST_RNG_SEED;
    expect(seed).toMatch(/^[0-9]+$/);
    expect(BigInt(seed) < 2n ** 64n).toBe(true);
  },
);

test('the nightly exploration run draws fresh seeds, refuses an empty filter, and keeps its counterexamples', () => {
  const source = read('.github/workflows/rust-property-exploration.yml');
  const exploration = Bun.YAML.parse(source);
  expect(source).not.toContain('PROPTEST_RNG_SEED');
  expect(Object.keys(exploration.on).sort()).toEqual(['schedule', 'workflow_dispatch']);
  expect(exploration.on.schedule).toHaveLength(1);
  expect(exploration.permissions).toEqual({ contents: 'read' });
  expect(Object.keys(exploration.jobs)).toEqual(['explore']);
  const job = exploration.jobs.explore;
  expect(job['timeout-minutes']).toBeGreaterThan(0);
  const stepNamed = name => job.steps.find(step => step.name === name);

  const guard = stepNamed('Require property tests in every crate that depends on proptest').run;
  expect(guard).toContain('set -euo pipefail');
  expect(guard).toContain("grep -l '^proptest' crates/*/Cargo.toml");
  expect(guard).toContain('--lib properties:: -- --list');
  expect(guard).toContain('exit 1');

  const rounds = stepNamed('Run the property tests with fresh random seeds').run;
  expect(rounds).toContain('set -euo pipefail');
  expect(rounds).toContain('cargo test --locked --profile ci-test --workspace --lib properties::');
  expect(job.steps.indexOf(stepNamed('Require property tests in every crate that depends on proptest')))
    .toBeLessThan(job.steps.indexOf(stepNamed('Run the property tests with fresh random seeds')));

  const upload = stepNamed('Retain the counterexamples');
  expect(upload.if).toBe('failure()');
  expect(upload.uses).toBe('actions/upload-artifact@v4');
  expect(upload.with.path).toBe('crates/*/proptest-regressions');
  expect(upload.with.name).toContain('${{ github.run_attempt }}');
});

test('every crate that depends on proptest declares a properties module in its library', () => {
  const crates = readdirSync(resolve(root, 'crates')).filter(crate => {
    try {
      return /^proptest\b/m.test(read(`crates/${crate}/Cargo.toml`));
    } catch {
      return false;
    }
  });
  expect(crates.length).toBeGreaterThan(0);
  for (const crate of crates) {
    const sources = new Bun.Glob('src/**/*.rs').scanSync(resolve(root, 'crates', crate));
    const declares = [...sources].some(file =>
      /^\s*mod [a-z0-9_]*properties;/m.test(read(`crates/${crate}/${file}`)),
    );
    expect(declares, crate).toBe(true);
  }
});
