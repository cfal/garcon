// Runs the storage and residency correctness tests that are #[ignore]d because
// they share process-global storage gate state (`garcon_ledger::storage_gate`):
// the recorder, its armed holds, and the controller-loop marker. Each test runs
// alone in a fresh process of its crate's library test binary and must report
// exactly one passing test, so a renamed or removed test fails the run. The
// binaries come from the workspace test build on the CI test profile, which the
// Rust Parity unit test step has already built: a single-package build would
// leave out the `test-support` features its dependents enable, and the tests with
// them.
//
//   bun scripts/run-isolated-storage-tests.ts [--repeat N] [--filter TEXT]

import { resolve } from 'node:path';

export interface IsolatedSuite {
  package: string;
  tests: readonly string[];
}

const GATE = 'server::tests::agent_command_faults::storage_decision_gate';
export const CI_TEST_PROFILE = 'ci-test';

// Timing captures, collectors, the callback peer cell, and the warm writer
// qualification, which bounds serving latency in wall-clock time, stay with the
// manually dispatched Storage Decision Gate.
export const ISOLATED_STORAGE_TESTS: readonly IsolatedSuite[] = [
  {
    package: 'garcon-controller',
    tests: [
      `${GATE}::bounded_readers::activity_leaf_retires_before_the_driver_releases_the_reader`,
      `${GATE}::bounded_readers::tail_rejections_keep_the_actual_durable_boundary`,
      `${GATE}::bounded_readers::unlocked_tail_requires_the_real_page_bound_and_yield`,
      `${GATE}::existing_readers::create_fence::fork_refuses_a_pending_delete_before_acceptance`,
      `${GATE}::existing_readers::create_fence::fork_run_refuses_a_pending_delete_before_acceptance`,
      `${GATE}::existing_readers::create_fence::plain_start_refuses_a_pending_delete_before_acceptance`,
      `${GATE}::existing_readers::create_fence::snapshot_start_refuses_a_pending_delete_before_acceptance`,
      `${GATE}::existing_readers::delayed_ticket_reply_and_its_fanout_survive_source_eviction_after_finished`,
      `${GATE}::existing_readers::held_existing_ticket_lookup_serves_other_chats_and_cannot_follow_recreation`,
      `${GATE}::existing_readers::ledger_outcomes::managed_metadata_restores_a_terminal_after_restart_but_not_on_its_successor`,
      `${GATE}::handoff_full::continuation_refuses_an_unsettled_startup_delete_before_command_acceptance`,
      `${GATE}::handoff_full::handoff_full_keeps_the_captured_writer_until_readers_and_checkpoint_settle`,
      `${GATE}::handoff_full::handoff_full_leaves_the_journal_unchanged_when_a_disk_reader_blocks_checkpoint`,
      `${GATE}::handoff_full::handoff_full_returns_the_writer_when_the_http_requester_disconnects`,
      `${GATE}::held::lifecycle::live_activity_reader_receipt_covers_physical_join`,
      `${GATE}::lease_admission::closed_producer_settlement_does_not_reopen_or_append`,
      `${GATE}::lease_admission::held_cold_open_preserves_local_source_child_permission_and_terminal`,
      `${GATE}::open_cache::tests::authorized_create_and_an_existing_only_waiter_share_the_new_writer`,
      `${GATE}::open_cache::tests::qualifies_cold_open_and_checkout_on_one_managed_controller`,
      `${GATE}::physical_lifecycle::an_undrained_shutdown_holds_the_workspace_until_process_exit`,
      `${GATE}::physical_lifecycle::cancelled_shutdown_waiter_does_not_release_the_workspace_lease`,
      `${GATE}::physical_lifecycle::cancelled_startup_holds_the_workspace_lease_through_orphan_rename`,
      `${GATE}::physical_lifecycle::delete_keeps_same_id_fenced_through_reader_join_and_trash_rename`,
      `${GATE}::physical_lifecycle::delete_success_keeps_a_refused_writer_fenced_until_shutdown_and_replay`,
      `${GATE}::physical_lifecycle::explicit_last_close_joins_after_its_waiter_is_cancelled`,
      `${GATE}::physical_lifecycle::failed_startup_keeps_installed_writer_and_workspace_lease_until_physical_close`,
      `${GATE}::physical_lifecycle::idle_delete::idle_evict_then_http_delete_joins_close_and_renames_once`,
      `${GATE}::physical_lifecycle::idle_delete::idle_evict_then_http_delete_preserves_the_refused_close_and_provider_reference`,
      `${GATE}::physical_lifecycle::idle_eviction_retires_the_unpinned_writer_without_stalling_serving`,
      `${GATE}::physical_lifecycle::shutdown_admits_the_cold_probe_for_already_committed_fanout`,
      `${GATE}::physical_lifecycle::startup_replays_the_failed_rename_before_same_id_can_be_seeded`,
      `${GATE}::physical_lifecycle::startup_retires_the_bootstrapped_key_for_a_prepared_delete`,
    ],
  },
  {
    package: 'garcon-ledger',
    tests: [
      'blocking_store::tests::cold_open_inverse_selects_only_the_armed_ledger',
      'blocking_store::tests::physical_close_only_plant_leaves_passive_off_loop',
      'store::bulk::tests::cancelled_replacement_batch_joins_delete_before_same_id_reuse',
      'store::bulk::tests::delete_fences_during_idle_eviction_and_never_inherits_a_failed_close_as_success',
      'store::passive_checkpoint::tests::gate_delete_reaches_physical_close_despite_reader_pinned_checkpoint',
      'store::passive_checkpoint::tests::gate_stock_timeout_is_scoped_and_fast_fail_records_real_sqlite_entry',
      'store::residency::checkout::delete_tests::delete_first_remains_a_transfer_during_rename_even_if_drain_begins',
      'store::residency::checkout::delete_tests::full_sql_failure_returns_the_writer_into_the_terminal_delete_fence',
      'store::residency::checkout::delete_tests::pinned_close_or_full_arbitrates_delete_and_drains_without_duplicate_physical_work',
      'store::residency::checkout::delete_tests::prospect_close_does_not_prune_the_pending_delete_before_rename',
    ],
  },
];

const PASSED_ONE = /^test result: ok\. 1 passed; 0 failed; 0 ignored;/;
const TEST_TIMEOUT_MS = 10 * 60_000;

interface CargoArtifact {
  reason?: string;
  package_id?: string;
  executable?: string | null;
  profile?: { test?: boolean };
  target?: { name?: string; kind?: string[] };
}

// The library test executable of `cargoPackage` among Cargo's JSON messages.
export function libraryTestExecutable(messages: string, cargoPackage: string): string {
  const target = cargoPackage.replaceAll('-', '_');
  const executables = messages.split('\n').filter(line => line.startsWith('{')).flatMap(line => {
    const message = JSON.parse(line) as CargoArtifact;
    return message.reason === 'compiler-artifact' && message.profile?.test && message.executable
      && message.target?.name === target && message.target.kind?.includes('lib') ? [message.executable] : [];
  });
  if (executables.length !== 1) {
    throw new Error(`Expected one library test executable for ${cargoPackage}, found ${executables.length}`);
  }
  return executables[0]!;
}

// The test names in libtest `--list` output.
export function listedTests(output: string): Set<string> {
  return new Set(output.split('\n').flatMap(line => {
    const match = /^(.+): test$/.exec(line.trim());
    return match ? [match[1]!] : [];
  }));
}

export function unlistedTests(planned: readonly string[], listed: Set<string>): string[] {
  return planned.filter(name => !listed.has(name));
}

// Whether an exact-name run passed exactly one test. A selector that matches
// nothing also exits successfully in libtest.
export function passedExactlyOne(exitCode: number | null, stdout: string): boolean {
  const summary = stdout.split('\n').reverse().find(line => line.startsWith('test result: '));
  return exitCode === 0 && summary !== undefined && PASSED_ONE.test(summary);
}

function run(command: string[], cwd: string, timeout?: number) {
  const result = Bun.spawnSync(command, { cwd, stdout: 'pipe', stderr: 'pipe', timeout });
  return { exitCode: result.exitCode, stdout: result.stdout.toString(), stderr: result.stderr.toString() };
}

function parseArgs(args: string[]): { repeat: number; filter: string } {
  let repeat = 1;
  let filter = '';
  for (let index = 0; index < args.length; index += 2) {
    const [flag, value] = [args[index], args[index + 1]];
    if (flag === '--repeat' && value && /^[1-9][0-9]*$/.test(value)) repeat = Number(value);
    else if (flag === '--filter' && value) filter = value;
    else throw new Error('usage: bun scripts/run-isolated-storage-tests.ts [--repeat N] [--filter TEXT]');
  }
  return { repeat, filter };
}

if (import.meta.main) {
  const { repeat, filter } = parseArgs(Bun.argv.slice(2));
  const root = resolve(import.meta.dir, '..');
  const failures: string[] = [];
  let passed = 0;
  const built = run(
    ['cargo', 'test', '--locked', '--profile', CI_TEST_PROFILE, '--workspace', '--no-run', '--message-format=json'], root,
  );
  if (built.exitCode !== 0) throw new Error(`The workspace tests did not build:\n${built.stderr.slice(-8000)}`);
  for (const suite of ISOLATED_STORAGE_TESTS) {
    const executable = libraryTestExecutable(built.stdout, suite.package);
    const listing = run([executable, '--list', '--ignored'], root);
    if (listing.exitCode !== 0) throw new Error(`${suite.package} did not list its tests:\n${listing.stderr}`);
    const missing = unlistedTests(suite.tests, listedTests(listing.stdout));
    if (missing.length > 0) throw new Error(`Not ignored tests of ${suite.package}:\n  ${missing.join('\n  ')}`);
    for (const test of suite.tests.filter(name => name.includes(filter))) {
      for (let attempt = 1; attempt <= repeat; attempt++) {
        const started = performance.now();
        const result = run([executable, '--exact', test, '--ignored', '--test-threads=1', '--nocapture'], root,
          TEST_TIMEOUT_MS);
        const seconds = ((performance.now() - started) / 1000).toFixed(1);
        if (passedExactlyOne(result.exitCode, result.stdout)) {
          passed++;
          console.log(`ok ${suite.package} ${test} #${attempt} (${seconds} s)`);
        } else {
          failures.push(`${suite.package} ${test} #${attempt}`);
          console.log(`FAILED ${suite.package} ${test} #${attempt} (${seconds} s, exit ${result.exitCode})`);
          console.log(`${result.stdout.slice(-4000)}\n${result.stderr.slice(-4000)}`);
        }
      }
    }
  }
  console.log(`${passed} passed, ${failures.length} failed`);
  if (failures.length > 0 || passed === 0) process.exit(1);
}
