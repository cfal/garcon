pub(super) const WORKFLOW_SCHEMA: &[&str] = &[
    "CREATE TABLE workflow_meta (
  singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
  store_id TEXT NOT NULL UNIQUE,
  revision INTEGER NOT NULL CHECK (revision >= 0),
  highest_run_id INTEGER NOT NULL DEFAULT 0 CHECK (highest_run_id >= 0)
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
    "CREATE INDEX workflow_archive_pending ON workflow_receipts(actor,operation_id)
       WHERE json_extract(result_json,'$.pendingArchive') IS NOT NULL",
    "CREATE UNIQUE INDEX workflow_deletion_run ON workflow_receipts(json_extract(result_json,'$.deletionRunId'))
       WHERE json_extract(result_json,'$.deletionRunId') IS NOT NULL",
    "CREATE INDEX workflow_deletion_pending ON workflow_receipts(actor,operation_id)
       WHERE json_extract(result_json,'$.deletionRunId') IS NOT NULL AND json_extract(result_json,'$.completed')=0",
    "CREATE TABLE workflow_runs (
      sequence INTEGER PRIMARY KEY AUTOINCREMENT,
      id TEXT NOT NULL UNIQUE,
      evaluator_version TEXT NOT NULL,
      status TEXT NOT NULL,
      origin_kind TEXT NOT NULL CHECK (origin_kind IN ('manual','schedule','chat')),
      archived INTEGER NOT NULL,
      updated_at TEXT NOT NULL,
      unresolved INTEGER NOT NULL CHECK (unresolved IN (0,1)),
      claimed INTEGER NOT NULL CHECK (claimed IN (0,1)),
      report_claimed INTEGER NOT NULL DEFAULT 0,
      summary_json TEXT NOT NULL,
      links_json TEXT NOT NULL,
      references_json TEXT
    ) STRICT",
    "CREATE TABLE pending_cleanup (id TEXT PRIMARY KEY) STRICT",
    "CREATE TABLE unresolved_attempts (
      sequence INTEGER PRIMARY KEY AUTOINCREMENT,
      run_id TEXT NOT NULL REFERENCES workflow_runs(id) ON DELETE CASCADE,
      operation_id TEXT NOT NULL,
      number INTEGER NOT NULL,
      executor_id TEXT NOT NULL,
      chat_id TEXT,
      request_id TEXT NOT NULL,
      turn_id TEXT NOT NULL,
      client_message_id TEXT NOT NULL,
      UNIQUE(run_id,operation_id,number)
    ) STRICT",
    "CREATE INDEX workflow_runs_reports ON workflow_runs(sequence) WHERE origin_kind='chat' AND report_claimed=0 AND status IN ('completed','failed','stopped','abandoned')",
    "CREATE INDEX workflow_runs_listing ON workflow_runs(archived, sequence DESC)",
    "CREATE INDEX workflow_runs_live ON workflow_runs(status) WHERE status IN ('active','blocked')",
    "CREATE INDEX workflow_history ON workflow_runs(updated_at DESC,id ASC)",
    "CREATE INDEX workflow_runs_origin_listing ON workflow_runs(archived, origin_kind, sequence DESC)",
    "CREATE TABLE workflow_triggered_starts (
  start_key TEXT PRIMARY KEY,
  run_id TEXT NOT NULL UNIQUE,
  intent_digest TEXT NOT NULL,
  result_json TEXT NOT NULL
) WITHOUT ROWID, STRICT",
    "CREATE TABLE workflow_pending_timers (
  run_id TEXT NOT NULL,
  operation_id TEXT NOT NULL,
  due_at_ms INTEGER NOT NULL,
  PRIMARY KEY (run_id, operation_id),
  FOREIGN KEY (run_id) REFERENCES workflow_runs(id) ON DELETE CASCADE
) WITHOUT ROWID, STRICT",
    "CREATE INDEX workflow_timers_due ON workflow_pending_timers(due_at_ms, run_id, operation_id)",
];

macro_rules! confirmed_link_trigger {
    ($event:literal) => {
        concat!(
            "CREATE TRIGGER ",
            $event,
            " NEW.chat_confirmed=1 AND NEW.chat_id IS NOT NULL AND EXISTS(
               SELECT 1 FROM workflow_operations WHERE run_id=NEW.run_id AND id=NEW.operation_id
                 AND kind IN ('agent','start-agent','shell','fork','resume_agent'))
             BEGIN
               INSERT INTO confirmed_links(run_id,chat_id,newest,attempt_count)
               VALUES (NEW.run_id,NEW.chat_id,NEW.sequence,1)
               ON CONFLICT(run_id,chat_id) DO UPDATE SET
                 newest=max(newest,excluded.newest),attempt_count=attempt_count+1;
             END"
        )
    };
}

pub(super) const JOURNAL_SCHEMA: &[&str] = &[
    EXECUTION_STATE,
    "CREATE TABLE frozen_source (digest TEXT PRIMARY KEY, bundle_json TEXT NOT NULL) STRICT",
    "CREATE TABLE workflow_selections(spec TEXT PRIMARY KEY, binding TEXT NOT NULL) STRICT",
    "CREATE TABLE workflow_run_targets (
  run_id TEXT NOT NULL REFERENCES execution_state(id),
  kind TEXT NOT NULL CHECK (kind IN ('executor','api-provider')),
  target_id TEXT NOT NULL,
  PRIMARY KEY (run_id, kind, target_id)
) WITHOUT ROWID, STRICT",
    "CREATE TABLE workflow_budgets (
  run_id TEXT NOT NULL REFERENCES execution_state(id),
  scope TEXT NOT NULL,
  launch_limit INTEGER NOT NULL CHECK (launch_limit >= 0),
  used INTEGER NOT NULL CHECK (used >= 0 AND used <= launch_limit),
  PRIMARY KEY (run_id, scope)
) WITHOUT ROWID, STRICT",
    WORKFLOW_OPERATIONS,
    WORKFLOW_OPERATIONS_STATUS,
    WORKFLOW_ATTEMPTS,
    "CREATE UNIQUE INDEX turn_receipts ON workflow_attempts(request_id) WHERE turn_reserved = 1",
    "CREATE TABLE turn_evidence(chat_id TEXT, turn_id TEXT, outcome TEXT, detached INTEGER NOT NULL DEFAULT 0, uncertain INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(chat_id,turn_id)) WITHOUT ROWID, STRICT",
    "CREATE INDEX unresolved_turns ON turn_evidence(chat_id,turn_id)
        WHERE outcome IS NULL OR uncertain=1",
    "CREATE INDEX confirmed_chat_settings ON workflow_attempts(chat_id)
        WHERE chat_confirmed=1 AND settings_json IS NOT NULL",
    "CREATE INDEX turn_subscribers ON workflow_attempts(chat_id,accepted_turn)
        WHERE accepted_turn IS NOT NULL",
    "CREATE INDEX unconfirmed_turns ON workflow_attempts(status)
        WHERE turn_reserved=1 AND receipt_json IS NULL AND status IN ('claimed','unknown')",
    "CREATE TABLE bypass_scopes(
      operation_id TEXT NOT NULL, settings TEXT NOT NULL, approved INTEGER NOT NULL DEFAULT 0,
      PRIMARY KEY(operation_id,settings)
    ) WITHOUT ROWID, STRICT",
    "CREATE UNIQUE INDEX approved_bypass ON bypass_scopes(settings) WHERE approved=1",
    "CREATE UNIQUE INDEX pending_bypass ON bypass_scopes(operation_id) WHERE approved=0",
    "CREATE TABLE changed_attempts (run_id TEXT PRIMARY KEY) STRICT",
    "CREATE TRIGGER inserted_attempt AFTER INSERT ON workflow_attempts
     WHEN NEW.chat_confirmed=1 OR (NEW.executor_id IS NOT NULL AND NEW.status='unknown')
     BEGIN INSERT OR IGNORE INTO changed_attempts VALUES (NEW.run_id); END",
    "CREATE TRIGGER updated_attempt AFTER UPDATE OF chat_confirmed,chat_id,executor_id,status,receipt_json,accepted_turn,late_outcome_json ON workflow_attempts
     WHEN OLD.chat_confirmed=1 OR NEW.chat_confirmed=1 OR
       (NEW.executor_id IS NOT NULL AND (OLD.status='unknown' OR NEW.status='unknown'))
     BEGIN INSERT OR IGNORE INTO changed_attempts VALUES (NEW.run_id); END",
    WORKFLOW_ATTEMPTS_RUN,
    "CREATE TABLE confirmed_links (
       run_id TEXT NOT NULL,
       chat_id TEXT NOT NULL,
       newest INTEGER NOT NULL REFERENCES workflow_attempts(sequence),
       attempt_count INTEGER NOT NULL CHECK (attempt_count>0),
       PRIMARY KEY(run_id,chat_id)
     ) WITHOUT ROWID, STRICT",
    "CREATE INDEX confirmed_recent ON confirmed_links(run_id,newest DESC)",
    confirmed_link_trigger!("inserted_link AFTER INSERT ON workflow_attempts WHEN"),
    confirmed_link_trigger!("confirmed_link AFTER UPDATE OF chat_confirmed ON workflow_attempts WHEN OLD.chat_confirmed=0 AND"),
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
  route TEXT NOT NULL,
  PRIMARY KEY (run_id, id),
  FOREIGN KEY (run_id, operation_id, attempt) REFERENCES workflow_attempts(run_id, operation_id, number)
) WITHOUT ROWID, STRICT",
    "CREATE TABLE workflow_events (
  run_id TEXT NOT NULL REFERENCES execution_state(id),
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
    "CREATE INDEX workflow_attempts_native_unknown ON workflow_attempts(sequence)
       WHERE status = 'unknown' AND late_outcome_json IS NULL AND executor_id IS NOT NULL",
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

const EXECUTION_STATE: &str = "CREATE TABLE execution_state (
  sequence INTEGER PRIMARY KEY AUTOINCREMENT,
  id TEXT NOT NULL UNIQUE,
  name TEXT NOT NULL,
  status TEXT NOT NULL CHECK (status IN ('active','completed','failed','blocked','stopped','abandoned')),
  definition_id TEXT,
  revision INTEGER,
  bundle_digest TEXT NOT NULL REFERENCES frozen_source(digest),
  snapshot_version INTEGER NOT NULL,
  evaluator_version TEXT NOT NULL,
  snapshot_json TEXT NOT NULL,
  journal_version INTEGER NOT NULL CHECK (journal_version >= 0),
  journal_bytes INTEGER NOT NULL CHECK (journal_bytes >= 0),
  settled_turn_bytes INTEGER NOT NULL DEFAULT 0 CHECK (settled_turn_bytes >= 0),
  last_event INTEGER NOT NULL CHECK (last_event >= 0),
  terminal_json TEXT,
  stopped_json TEXT,
  abandoned_json TEXT,
  archived_json TEXT,
  archived INTEGER NOT NULL CHECK (archived IN (0, 1)),
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  origin_kind TEXT NOT NULL DEFAULT 'manual' CHECK (origin_kind IN ('manual','schedule','chat')),
  origin_json TEXT CHECK ((origin_kind = 'manual') = (origin_json IS NULL)),
  report_claimed INTEGER NOT NULL DEFAULT 0,
  CHECK ((definition_id IS NULL) = (revision IS NULL)),
  CHECK ((archived = 1) = (archived_json IS NOT NULL))
) STRICT";

const WORKFLOW_OPERATIONS: &str = "CREATE TABLE workflow_operations (
  run_id TEXT NOT NULL REFERENCES execution_state(id),
  id TEXT NOT NULL,
  ordinal INTEGER NOT NULL,
  branch_key TEXT NOT NULL,
  sequence INTEGER NOT NULL CHECK (sequence >= 0),
  action_id TEXT NOT NULL,
  occurrence INTEGER NOT NULL,
  kind TEXT NOT NULL CHECK (kind IN ('agent','shell','user_decision','fork','timer','workspace','start-agent','get_turn','resume_agent')),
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

const WORKFLOW_ATTEMPTS: &str = "CREATE TABLE workflow_attempts (
  sequence INTEGER PRIMARY KEY AUTOINCREMENT,
  run_id TEXT NOT NULL,
  operation_id TEXT NOT NULL,
  number INTEGER NOT NULL CHECK (number >= 1),
  status TEXT NOT NULL CHECK (status IN ('claimed','succeeded','failed','unknown')),
  executor_id TEXT,
  chat_id TEXT,
  request_id TEXT,
  turn_id TEXT,
  client_message_id TEXT,
  chat_confirmed INTEGER NOT NULL CHECK (chat_confirmed IN (0, 1)),
  claimed_at TEXT NOT NULL,
  settled_at TEXT,
  reason TEXT,
  late_outcome_json TEXT,
  settings_json TEXT,
  turn_reserved INTEGER NOT NULL DEFAULT 0,
  receipt_json TEXT,
  accepted_turn TEXT,
  UNIQUE (run_id, operation_id, number),
  FOREIGN KEY (run_id, operation_id) REFERENCES workflow_operations(run_id, id),
  CHECK ((status = 'claimed') = (settled_at IS NULL)),
  CHECK ((executor_id IS NULL AND chat_id IS NULL AND request_id IS NULL AND turn_id IS NULL
          AND client_message_id IS NULL AND chat_confirmed = 0)
         OR (executor_id IS NOT NULL AND request_id IS NOT NULL AND turn_id IS NOT NULL
             AND client_message_id IS NOT NULL))
) STRICT";
const WORKFLOW_ATTEMPTS_RUN: &str =
    "CREATE INDEX workflow_attempts_run ON workflow_attempts(run_id, sequence)";
const WORKFLOW_ATTEMPTS_CLAIMED: &str =
    "CREATE INDEX workflow_attempts_claimed ON workflow_attempts(run_id) WHERE status = 'claimed'";
const WORKFLOW_ATTEMPTS_UNKNOWN: &str = "CREATE INDEX workflow_attempts_unknown ON workflow_attempts(sequence) WHERE status = 'unknown' AND late_outcome_json IS NULL";
