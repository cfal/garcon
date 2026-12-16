import { stripVTControlCharacters } from 'node:util';

export interface FenceSuite {
  package: string;
  tests: readonly string[];
}

const GATE = 'server::tests::agent_command_faults::storage_decision_gate';

export const STORAGE_FENCE_TESTS: readonly FenceSuite[] = [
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
      `${GATE}::existing_readers::delayed_control_receipt_and_its_fanout_survive_source_eviction_after_finished`,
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

export function storageFenceManifestProblems(suites: readonly FenceSuite[]): string[] {
  const expected = new Map([
    ['garcon-controller', 32],
    ['garcon-ledger', 10],
  ]);
  const problems: string[] = [];
  for (const suite of suites) {
    const count = expected.get(suite.package);
    if (count === undefined) {
      problems.push(`Unexpected or repeated storage fence suite: ${suite.package}`);
      continue;
    }
    expected.delete(suite.package);
    if (suite.tests.length !== count) {
      problems.push(`Expected ${count} storage fence tests for ${suite.package}, found ${suite.tests.length}`);
    }
    const seen = new Set<string>();
    for (const test of suite.tests) {
      if (seen.has(test)) problems.push(`Repeated storage fence test for ${suite.package}: ${test}`);
      seen.add(test);
    }
  }
  for (const packageName of expected.keys()) {
    problems.push(`Missing storage fence suite: ${packageName}`);
  }
  return problems;
}

export type TestStatus = 'ok' | 'FAILED' | 'ignored';

const LIBRARY_SECTION = /^\s*Running unittests src[\\/]lib\.rs \(.*[\\/]([A-Za-z0-9_]+)-[0-9a-f]+(?:\.exe)?\)\s*$/;
const OTHER_SECTION = /^\s*(?:Running|Doc-tests) /;
const RESULT = /^test (\S+) \.\.\. (ok|FAILED|ignored)\b/;

export function libraryTestResults(log: string): Map<string, Map<string, TestStatus>> {
  const results = new Map<string, Map<string, TestStatus>>();
  let current: Map<string, TestStatus> | undefined;
  for (const line of stripVTControlCharacters(log).split(/\r?\n/)) {
    const library = LIBRARY_SECTION.exec(line);
    if (library) {
      const target = library[1]!;
      current = results.get(target) ?? new Map();
      results.set(target, current);
      continue;
    }
    if (OTHER_SECTION.test(line)) {
      current = undefined;
      continue;
    }
    const result = RESULT.exec(line);
    if (result && current) current.set(result[1]!, result[2] as TestStatus);
  }
  return results;
}

export function fenceProblems(
  results: Map<string, Map<string, TestStatus>>,
  suites: readonly FenceSuite[] = STORAGE_FENCE_TESTS,
): string[] {
  const problems: string[] = [];
  for (const suite of suites) {
    const library = results.get(suite.package.replaceAll('-', '_'));
    for (const test of suite.tests) {
      const status = library?.get(test);
      if (status === 'ok') continue;
      if (status) {
        problems.push(`${suite.package} ${test} was ${status}`);
        continue;
      }
      const name = test.slice(test.lastIndexOf('::') + 2);
      const moved = [...(library?.keys() ?? [])].filter(path => path.endsWith(`::${name}`));
      problems.push(moved.length > 0
        ? `${suite.package} ${test} ran under a different path: ${moved.join(', ')}`
        : `${suite.package} ${test} did not run in the ${suite.package} library tests`);
    }
  }
  return problems;
}

if (import.meta.main) {
  const [log] = Bun.argv.slice(2);
  if (!log) throw new Error('usage: bun scripts/check-storage-fence-tests.ts <cargo test log>');
  const manifestProblems = storageFenceManifestProblems(STORAGE_FENCE_TESTS);
  if (manifestProblems.length > 0) {
    console.error(manifestProblems.join('\n'));
    process.exit(1);
  }
  const problems = fenceProblems(libraryTestResults(await Bun.file(log).text()));
  const total = STORAGE_FENCE_TESTS.reduce((count, suite) => count + suite.tests.length, 0);
  if (problems.length > 0) {
    console.log(problems.join('\n'));
    console.log(`${problems.length} of ${total} storage fence tests did not pass under their listed paths`);
    process.exit(1);
  }
  console.log(`${total} storage fence tests passed under their listed paths`);
}
