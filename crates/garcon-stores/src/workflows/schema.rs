use rusqlite::OptionalExtension;

pub(super) const WORKFLOW_SCHEMA_V1: &[&str] = &[
    "CREATE TABLE workflow_meta (
  singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
  store_id TEXT NOT NULL UNIQUE,
  revision INTEGER NOT NULL CHECK (revision >= 0)
) STRICT",
    "CREATE TABLE workflow_bundles (
  digest TEXT PRIMARY KEY,
  bundle_json TEXT NOT NULL,
  byte_size INTEGER NOT NULL,
  created_at TEXT NOT NULL
) STRICT",
    "CREATE TABLE workflow_definitions (
  sequence INTEGER PRIMARY KEY AUTOINCREMENT,
  id TEXT NOT NULL UNIQUE,
  name TEXT NOT NULL,
  head_revision INTEGER NOT NULL CHECK (head_revision >= 1),
  updated_at TEXT NOT NULL,
  deleted_at TEXT
) STRICT",
    "CREATE TABLE workflow_revisions (
  definition_id TEXT NOT NULL REFERENCES workflow_definitions(id),
  revision INTEGER NOT NULL,
  name TEXT NOT NULL,
  bundle_digest TEXT NOT NULL REFERENCES workflow_bundles(digest),
  published_at TEXT NOT NULL,
  published_by TEXT NOT NULL,
  PRIMARY KEY (definition_id, revision)
) WITHOUT ROWID, STRICT",
    "CREATE TABLE workflow_receipts (
  actor TEXT NOT NULL,
  operation_id TEXT NOT NULL,
  fingerprint TEXT NOT NULL,
  result_json TEXT NOT NULL,
  PRIMARY KEY (actor, operation_id)
) WITHOUT ROWID, STRICT",
    WORKFLOW_RUNS_V1,
    "CREATE INDEX workflow_runs_listing ON workflow_runs(archived, sequence DESC)",
    "CREATE INDEX workflow_runs_live ON workflow_runs(status) WHERE status IN ('active','blocked')",
    "CREATE TABLE workflow_run_targets (
  run_id TEXT NOT NULL REFERENCES workflow_runs(id),
  kind TEXT NOT NULL CHECK (kind IN ('executor','api-provider')),
  target_id TEXT NOT NULL,
  PRIMARY KEY (run_id, kind, target_id)
) WITHOUT ROWID, STRICT",
    "CREATE TABLE workflow_budgets (
  run_id TEXT NOT NULL REFERENCES workflow_runs(id),
  scope TEXT NOT NULL,
  launch_limit INTEGER NOT NULL CHECK (launch_limit >= 0),
  used INTEGER NOT NULL CHECK (used >= 0 AND used <= launch_limit),
  PRIMARY KEY (run_id, scope)
) WITHOUT ROWID, STRICT",
    WORKFLOW_OPERATIONS_V1,
    WORKFLOW_OPERATIONS_STATUS,
    WORKFLOW_ATTEMPTS_V1,
    WORKFLOW_ATTEMPTS_RUN,
    WORKFLOW_ATTEMPTS_CLAIMED,
    WORKFLOW_ATTEMPTS_UNKNOWN,
    "CREATE TABLE workflow_checkpoints (
  run_id TEXT NOT NULL,
  id TEXT NOT NULL,
  operation_id TEXT NOT NULL,
  attempt INTEGER NOT NULL,
  executor_id TEXT NOT NULL,
  chat_id TEXT NOT NULL,
  view_id TEXT NOT NULL,
  ordinal INTEGER NOT NULL CHECK (ordinal >= 0),
  source_turn_id TEXT NOT NULL,
  anchor_ordinal INTEGER NOT NULL CHECK (anchor_ordinal >= 0),
  agent_ownership_epoch TEXT NOT NULL,
  PRIMARY KEY (run_id, id),
  FOREIGN KEY (run_id, operation_id, attempt) REFERENCES workflow_attempts(run_id, operation_id, number)
) WITHOUT ROWID, STRICT",
    "CREATE TABLE workflow_events (
  run_id TEXT NOT NULL REFERENCES workflow_runs(id),
  sequence INTEGER NOT NULL CHECK (sequence >= 1),
  version INTEGER NOT NULL,
  kind TEXT NOT NULL,
  operation_id TEXT,
  at TEXT NOT NULL,
  payload_json TEXT NOT NULL,
  PRIMARY KEY (run_id, sequence)
) WITHOUT ROWID, STRICT",
    "CREATE TABLE workflow_intakes (
  run_id TEXT NOT NULL,
  producer_operation_id TEXT NOT NULL,
  signal_id TEXT NOT NULL,
  closed_sequence INTEGER,
  closed_attempt INTEGER,
  PRIMARY KEY (run_id, producer_operation_id, signal_id),
  FOREIGN KEY (run_id, producer_operation_id) REFERENCES workflow_operations(run_id, id)
) WITHOUT ROWID, STRICT",
    "CREATE TABLE workflow_subscriptions (
  run_id TEXT NOT NULL,
  producer_operation_id TEXT NOT NULL,
  signal_id TEXT NOT NULL,
  subscription_id TEXT NOT NULL,
  PRIMARY KEY (run_id, producer_operation_id, signal_id, subscription_id),
  FOREIGN KEY (run_id, producer_operation_id, signal_id) REFERENCES workflow_intakes(run_id, producer_operation_id, signal_id)
) WITHOUT ROWID, STRICT",
    "CREATE TABLE workflow_signals (
  run_id TEXT NOT NULL,
  producer_operation_id TEXT NOT NULL,
  signal_id TEXT NOT NULL,
  item_key TEXT NOT NULL,
  digest TEXT NOT NULL,
  event_sequence INTEGER NOT NULL,
  PRIMARY KEY (run_id, producer_operation_id, signal_id, item_key),
  FOREIGN KEY (run_id, producer_operation_id, signal_id) REFERENCES workflow_intakes(run_id, producer_operation_id, signal_id),
  FOREIGN KEY (run_id, event_sequence) REFERENCES workflow_events(run_id, sequence)
) WITHOUT ROWID, STRICT",
    "CREATE TABLE workflow_deliveries (
  run_id TEXT NOT NULL,
  producer_operation_id TEXT NOT NULL,
  signal_id TEXT NOT NULL,
  item_key TEXT NOT NULL,
  subscription_id TEXT NOT NULL,
  operation_id TEXT NOT NULL,
  PRIMARY KEY (run_id, producer_operation_id, signal_id, item_key, subscription_id),
  FOREIGN KEY (run_id, producer_operation_id, signal_id, item_key) REFERENCES workflow_signals(run_id, producer_operation_id, signal_id, item_key),
  FOREIGN KEY (run_id, producer_operation_id, signal_id, subscription_id) REFERENCES workflow_subscriptions(run_id, producer_operation_id, signal_id, subscription_id),
  FOREIGN KEY (run_id, operation_id) REFERENCES workflow_operations(run_id, id)
) WITHOUT ROWID, STRICT",
    "PRAGMA user_version = 1",
];

const WORKFLOW_RUNS_V1: &str = "CREATE TABLE workflow_runs (
  sequence INTEGER PRIMARY KEY AUTOINCREMENT,
  id TEXT NOT NULL UNIQUE,
  name TEXT NOT NULL,
  status TEXT NOT NULL CHECK (status IN ('active','completed','failed','blocked','stopped','abandoned')),
  definition_id TEXT,
  revision INTEGER,
  bundle_digest TEXT NOT NULL REFERENCES workflow_bundles(digest),
  snapshot_version INTEGER NOT NULL,
  evaluator_version TEXT NOT NULL,
  snapshot_json TEXT NOT NULL,
  journal_version INTEGER NOT NULL CHECK (journal_version >= 0),
  journal_bytes INTEGER NOT NULL CHECK (journal_bytes >= 0),
  last_event INTEGER NOT NULL CHECK (last_event >= 0),
  terminal_json TEXT,
  stopped_json TEXT,
  abandoned_json TEXT,
  archived_json TEXT,
  archived INTEGER NOT NULL CHECK (archived IN (0, 1)),
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  FOREIGN KEY (definition_id, revision) REFERENCES workflow_revisions(definition_id, revision),
  CHECK ((definition_id IS NULL) = (revision IS NULL)),
  CHECK ((archived = 1) = (archived_json IS NOT NULL))
) STRICT";

const WORKFLOW_OPERATIONS_V1: &str = "CREATE TABLE workflow_operations (
  run_id TEXT NOT NULL REFERENCES workflow_runs(id),
  id TEXT NOT NULL,
  ordinal INTEGER NOT NULL,
  branch_key TEXT NOT NULL,
  sequence INTEGER NOT NULL CHECK (sequence >= 0),
  action_id TEXT NOT NULL,
  occurrence INTEGER NOT NULL,
  kind TEXT NOT NULL CHECK (kind IN ('agent','shell','user_decision','fork')),
  origin TEXT NOT NULL CHECK (origin IN ('program','run-only')),
  status TEXT NOT NULL CHECK (status IN ('pending','running','completed','failed','unknown','stopped','budget-limited')),
  intent_digest TEXT NOT NULL,
  data_json TEXT NOT NULL,
  fork_source TEXT,
  causes_json TEXT NOT NULL,
  source_json TEXT,
  attempts INTEGER NOT NULL CHECK (attempts >= 0),
  result_sequence INTEGER,
  created_version INTEGER NOT NULL,
  PRIMARY KEY (run_id, id),
  UNIQUE (run_id, ordinal),
  UNIQUE (run_id, branch_key, sequence),
  FOREIGN KEY (run_id, fork_source) REFERENCES workflow_checkpoints(run_id, id),
  CHECK ((kind = 'fork') = (fork_source IS NOT NULL))
) WITHOUT ROWID, STRICT";

const WORKFLOW_OPERATIONS_STATUS: &str =
    "CREATE INDEX workflow_operations_status ON workflow_operations(run_id, status)";

const WORKFLOW_ATTEMPTS_V1: &str = "CREATE TABLE workflow_attempts (
  sequence INTEGER PRIMARY KEY AUTOINCREMENT,
  run_id TEXT NOT NULL,
  operation_id TEXT NOT NULL,
  number INTEGER NOT NULL CHECK (number >= 1),
  status TEXT NOT NULL CHECK (status IN ('claimed','succeeded','failed','unknown')),
  executor_id TEXT NOT NULL,
  chat_id TEXT,
  request_id TEXT NOT NULL,
  turn_id TEXT NOT NULL,
  client_message_id TEXT NOT NULL,
  chat_confirmed INTEGER NOT NULL CHECK (chat_confirmed IN (0, 1)),
  claimed_at TEXT NOT NULL,
  settled_at TEXT,
  reason TEXT,
  late_outcome_json TEXT,
  UNIQUE (run_id, operation_id, number),
  FOREIGN KEY (run_id, operation_id) REFERENCES workflow_operations(run_id, id),
  CHECK ((status = 'claimed') = (settled_at IS NULL))
) STRICT";
const WORKFLOW_ATTEMPTS_RUN: &str =
    "CREATE INDEX workflow_attempts_run ON workflow_attempts(run_id, sequence)";
const WORKFLOW_ATTEMPTS_CLAIMED: &str =
    "CREATE INDEX workflow_attempts_claimed ON workflow_attempts(run_id) WHERE status = 'claimed'";
const WORKFLOW_ATTEMPTS_UNKNOWN: &str = "CREATE INDEX workflow_attempts_unknown ON workflow_attempts(sequence) WHERE status = 'unknown' AND late_outcome_json IS NULL";

const RUN_ORIGIN_KIND: &str = "origin_kind TEXT NOT NULL DEFAULT 'manual' CHECK (origin_kind IN ('manual','schedule','pullRequest'))";
const RUN_ORIGIN_JSON: &str =
    "origin_json TEXT CHECK ((origin_kind = 'manual') = (origin_json IS NULL))";

const V2_ADDITIONS: &[&str] = &[
    "CREATE INDEX workflow_attempts_native_unknown ON workflow_attempts(sequence)
       WHERE status = 'unknown' AND late_outcome_json IS NULL AND executor_id IS NOT NULL",
    "CREATE INDEX workflow_runs_origin_listing ON workflow_runs(archived, origin_kind, sequence DESC)",
    "CREATE TABLE workflow_triggered_starts (
  start_key TEXT PRIMARY KEY,
  run_id TEXT NOT NULL UNIQUE REFERENCES workflow_runs(id),
  intent_digest TEXT NOT NULL,
  result_json TEXT NOT NULL
) WITHOUT ROWID, STRICT",
    "CREATE TABLE workflow_pending_timers (
  run_id TEXT NOT NULL,
  operation_id TEXT NOT NULL,
  due_at_ms INTEGER NOT NULL,
  PRIMARY KEY (run_id, operation_id),
  FOREIGN KEY (run_id, operation_id) REFERENCES workflow_operations(run_id, id)
) WITHOUT ROWID, STRICT",
    "CREATE INDEX workflow_timers_due ON workflow_pending_timers(due_at_ms, run_id, operation_id)",
    "CREATE TABLE workflow_attempt_signal_usage (
  run_id TEXT NOT NULL,
  operation_id TEXT NOT NULL,
  attempt INTEGER NOT NULL,
  items INTEGER NOT NULL CHECK (items > 0),
  bytes INTEGER NOT NULL CHECK (bytes > 0),
  PRIMARY KEY (run_id, operation_id, attempt),
  FOREIGN KEY (run_id, operation_id, attempt) REFERENCES workflow_attempts(run_id, operation_id, number)
) WITHOUT ROWID, STRICT",
];

fn attempts_v2(name: &str) -> String {
    WORKFLOW_ATTEMPTS_V1
        .replacen(
            "CREATE TABLE workflow_attempts",
            &format!("CREATE TABLE {name}"),
            1,
        )
        .replace("executor_id TEXT NOT NULL", "executor_id TEXT")
        .replace("request_id TEXT NOT NULL", "request_id TEXT")
        .replace("turn_id TEXT NOT NULL", "turn_id TEXT")
        .replace("client_message_id TEXT NOT NULL", "client_message_id TEXT")
        .replace(
            "\n) STRICT",
            ",
  CHECK ((executor_id IS NULL AND chat_id IS NULL AND request_id IS NULL AND turn_id IS NULL
          AND client_message_id IS NULL AND chat_confirmed = 0)
         OR (executor_id IS NOT NULL AND request_id IS NOT NULL AND turn_id IS NOT NULL
             AND client_message_id IS NOT NULL))
) STRICT",
        )
}

fn operations_v2(name: &str) -> String {
    WORKFLOW_OPERATIONS_V1
        .replacen(
            "CREATE TABLE workflow_operations",
            &format!("CREATE TABLE {name}"),
            1,
        )
        .replace(
            "'user_decision','fork'",
            "'user_decision','fork','timer','workspace','start-agent'",
        )
}

pub(super) fn expected_schema(version: i64) -> Vec<String> {
    let mut schema: Vec<_> = WORKFLOW_SCHEMA_V1
        .iter()
        .filter(|sql| sql.starts_with("CREATE "))
        .map(|&sql| match (version, sql) {
            (2, WORKFLOW_OPERATIONS_V1) => operations_v2("\"workflow_operations\""),
            (2, WORKFLOW_ATTEMPTS_V1) => attempts_v2("\"workflow_attempts\""),
            (2, WORKFLOW_RUNS_V1) => WORKFLOW_RUNS_V1.replace(
                "updated_at TEXT NOT NULL,",
                &format!("updated_at TEXT NOT NULL, {RUN_ORIGIN_KIND}, {RUN_ORIGIN_JSON},"),
            ),
            _ => sql.to_owned(),
        })
        .collect();
    if version == 2 {
        schema.extend(V2_ADDITIONS.iter().map(|&sql| sql.to_owned()));
    }
    schema.sort();
    schema
}

pub(super) fn upgrade_to_v2(db: &rusqlite::Connection) -> rusqlite::Result<()> {
    db.execute_batch(&operations_v2("workflow_operations_v2"))?;
    db.execute_batch(
        "INSERT INTO workflow_operations_v2 SELECT * FROM workflow_operations;
         DROP TABLE workflow_operations;
         ALTER TABLE workflow_operations_v2 RENAME TO workflow_operations;",
    )?;
    db.execute_batch(WORKFLOW_OPERATIONS_STATUS)?;
    let attempt_sequence: Option<i64> = db
        .query_row(
            "SELECT seq FROM sqlite_sequence WHERE name = 'workflow_attempts'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    db.execute_batch(&attempts_v2("workflow_attempts_v2"))?;
    db.execute_batch(
        "INSERT INTO workflow_attempts_v2 SELECT * FROM workflow_attempts;
         DROP TABLE workflow_attempts;
         ALTER TABLE workflow_attempts_v2 RENAME TO workflow_attempts;",
    )?;
    if let Some(sequence) = attempt_sequence {
        db.execute(
            "DELETE FROM sqlite_sequence WHERE name = 'workflow_attempts'",
            [],
        )?;
        db.execute(
            "INSERT INTO sqlite_sequence(name, seq) VALUES ('workflow_attempts', ?)",
            [sequence],
        )?;
    }
    for index in [
        WORKFLOW_ATTEMPTS_RUN,
        WORKFLOW_ATTEMPTS_CLAIMED,
        WORKFLOW_ATTEMPTS_UNKNOWN,
    ] {
        db.execute_batch(index)?;
    }
    db.execute_batch(&format!(
        "ALTER TABLE workflow_runs ADD COLUMN {RUN_ORIGIN_KIND};
         ALTER TABLE workflow_runs ADD COLUMN {RUN_ORIGIN_JSON};"
    ))?;
    db.execute_batch(&V2_ADDITIONS.join(";\n"))?;
    db.pragma_update(None, "user_version", 2)
}
