PRAGMA foreign_keys = OFF;
BEGIN TRANSACTION;
CREATE TABLE workflow_attempts (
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
) STRICT;
CREATE TABLE workflow_budgets (
  run_id TEXT NOT NULL REFERENCES workflow_runs(id),
  scope TEXT NOT NULL,
  launch_limit INTEGER NOT NULL CHECK (launch_limit >= 0),
  used INTEGER NOT NULL CHECK (used >= 0 AND used <= launch_limit),
  PRIMARY KEY (run_id, scope)
) WITHOUT ROWID, STRICT;
CREATE TABLE workflow_bundles (
  digest TEXT PRIMARY KEY,
  bundle_json TEXT NOT NULL,
  byte_size INTEGER NOT NULL,
  created_at TEXT NOT NULL
) STRICT;
CREATE TABLE workflow_checkpoints (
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
) WITHOUT ROWID, STRICT;
CREATE TABLE workflow_definitions (
  sequence INTEGER PRIMARY KEY AUTOINCREMENT,
  id TEXT NOT NULL UNIQUE,
  name TEXT NOT NULL,
  head_revision INTEGER NOT NULL CHECK (head_revision >= 1),
  updated_at TEXT NOT NULL,
  deleted_at TEXT
) STRICT;
CREATE TABLE workflow_deliveries (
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
) WITHOUT ROWID, STRICT;
CREATE TABLE workflow_events (
  run_id TEXT NOT NULL REFERENCES workflow_runs(id),
  sequence INTEGER NOT NULL CHECK (sequence >= 1),
  version INTEGER NOT NULL,
  kind TEXT NOT NULL,
  operation_id TEXT,
  at TEXT NOT NULL,
  payload_json TEXT NOT NULL,
  PRIMARY KEY (run_id, sequence)
) WITHOUT ROWID, STRICT;
CREATE TABLE workflow_intakes (
  run_id TEXT NOT NULL,
  producer_operation_id TEXT NOT NULL,
  signal_id TEXT NOT NULL,
  closed_sequence INTEGER,
  closed_attempt INTEGER,
  PRIMARY KEY (run_id, producer_operation_id, signal_id),
  FOREIGN KEY (run_id, producer_operation_id) REFERENCES workflow_operations(run_id, id)
) WITHOUT ROWID, STRICT;
CREATE TABLE workflow_meta (
  singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
  store_id TEXT NOT NULL UNIQUE,
  revision INTEGER NOT NULL CHECK (revision >= 0)
) STRICT;
CREATE TABLE workflow_operations (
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
) WITHOUT ROWID, STRICT;
CREATE TABLE workflow_receipts (
  actor TEXT NOT NULL,
  operation_id TEXT NOT NULL,
  fingerprint TEXT NOT NULL,
  result_json TEXT NOT NULL,
  PRIMARY KEY (actor, operation_id)
) WITHOUT ROWID, STRICT;
CREATE TABLE workflow_revisions (
  definition_id TEXT NOT NULL REFERENCES workflow_definitions(id),
  revision INTEGER NOT NULL,
  name TEXT NOT NULL,
  bundle_digest TEXT NOT NULL REFERENCES workflow_bundles(digest),
  published_at TEXT NOT NULL,
  published_by TEXT NOT NULL,
  PRIMARY KEY (definition_id, revision)
) WITHOUT ROWID, STRICT;
CREATE TABLE workflow_run_targets (
  run_id TEXT NOT NULL REFERENCES workflow_runs(id),
  kind TEXT NOT NULL CHECK (kind IN ('executor','api-provider')),
  target_id TEXT NOT NULL,
  PRIMARY KEY (run_id, kind, target_id)
) WITHOUT ROWID, STRICT;
CREATE TABLE workflow_runs (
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
) STRICT;
CREATE TABLE workflow_signals (
  run_id TEXT NOT NULL,
  producer_operation_id TEXT NOT NULL,
  signal_id TEXT NOT NULL,
  item_key TEXT NOT NULL,
  digest TEXT NOT NULL,
  event_sequence INTEGER NOT NULL,
  PRIMARY KEY (run_id, producer_operation_id, signal_id, item_key),
  FOREIGN KEY (run_id, producer_operation_id, signal_id) REFERENCES workflow_intakes(run_id, producer_operation_id, signal_id),
  FOREIGN KEY (run_id, event_sequence) REFERENCES workflow_events(run_id, sequence)
) WITHOUT ROWID, STRICT;
CREATE TABLE workflow_subscriptions (
  run_id TEXT NOT NULL,
  producer_operation_id TEXT NOT NULL,
  signal_id TEXT NOT NULL,
  subscription_id TEXT NOT NULL,
  PRIMARY KEY (run_id, producer_operation_id, signal_id, subscription_id),
  FOREIGN KEY (run_id, producer_operation_id, signal_id) REFERENCES workflow_intakes(run_id, producer_operation_id, signal_id)
) WITHOUT ROWID, STRICT;
INSERT INTO "workflow_attempts" VALUES(1,'run-1','run/run-1/1',1,'succeeded','local','1700000000000001','id-1','id-2','id-3',1,'2025-01-02T00:00:00.000Z','2025-01-02T00:00:00.000Z',NULL,NULL);
INSERT INTO "workflow_budgets" VALUES('run-1','',2,1);
INSERT INTO "workflow_bundles" VALUES('sha256:5290eb4f705f27050c1a3e01cfd909b7cda9bb2748fabdceea62e7f256c4612f','{"entry":"main.lua","files":{"main.lua":"\nlocal write = agent { id=\"write\", prompt=\"Write the sample.\" }\nlocal unrelated = agent { id=\"unrelated\", prompt=\"Unused example.\" }\nlocal fix = agent { id=\"fix\", fork_sources={\"unrelated\"}, prompt=\"Fix the sample.\" }\nlocal review = user_decision { id=\"review\", prompt=\"Approve?\", choices={{id=\"approve\"}, {id=\"fork\"}} }\nreturn workflow { name=\"V1 migration sample\", run=function()\n  local draft = write:run {}\n  if review:ask({text=draft.text}).choice == \"fork\" then\n    return fix:fork(draft.checkpoint, {}).text\n  end\n  return draft.text\nend }"}}',554,'2025-01-02T00:00:00.000Z');
INSERT INTO "workflow_checkpoints" VALUES('run-1','run/run-1/1/checkpoint/1','run/run-1/1',1,'local','1700000000000001','view-a',7,'id-2',6,'epoch-a');
INSERT INTO "workflow_events" VALUES('run-1',1,2,'succeeded','run/run-1/1','2025-01-02T00:00:00.000Z','{"kind":"succeeded","operationId":"run/run-1/1","attempt":1,"result":{"text":"Synthetic completed draft"},"checkpointId":"run/run-1/1/checkpoint/1","reconciled":false}');
INSERT INTO "workflow_meta" VALUES(1,'00000000-0000-4000-8000-000000000001',6);
INSERT INTO "workflow_operations" VALUES('run-1','run/run-1/1',1,'[]',1,'write',1,'agent','program','completed','sha256:ceb280d80e803dd4ae4059462b6cef0666ac145b2c0e66868bd72f6a5302ceec','{}',NULL,'[{"kind":"entry"}]','{"bundleDigest":"sha256:5290eb4f705f27050c1a3e01cfd909b7cda9bb2748fabdceea62e7f256c4612f","relativeFile":"main.lua","line":7}',1,1,1);
INSERT INTO "workflow_operations" VALUES('run-1','run/run-1/2',2,'[]',2,'review',1,'user_decision','program','pending','sha256:5ea9942c2c308191c2ea5df8c1ed4c455a7173c930be5914111f190dab7e9327','{"text":"Synthetic completed draft"}',NULL,'[{"kind":"completion","operationId":"run/run-1/1"}]','{"bundleDigest":"sha256:5290eb4f705f27050c1a3e01cfd909b7cda9bb2748fabdceea62e7f256c4612f","relativeFile":"main.lua","line":8}',0,NULL,3);
INSERT INTO "workflow_receipts" VALUES('user-a','start','sha256:642a16ff93e84e46a6566457ab48b59a02db3e7d76d31de27c6a28223413fdee','{"runId":"run-1","bundleDigest":"sha256:5290eb4f705f27050c1a3e01cfd909b7cda9bb2748fabdceea62e7f256c4612f","definitionId":null,"revision":null,"journalVersion":0,"createdAt":"2025-01-02T00:00:00.000Z"}');
INSERT INTO "workflow_run_targets" VALUES('run-1','executor','local');
INSERT INTO "workflow_runs" VALUES(1,'run-1','V1 migration sample','active',NULL,NULL,'sha256:5290eb4f705f27050c1a3e01cfd909b7cda9bb2748fabdceea62e7f256c4612f',1,'garcon-workflows/1 lua-5.4','{"snapshotVersion":1,"evaluatorVersion":"garcon-workflows/1 lua-5.4","bundleDigest":"sha256:5290eb4f705f27050c1a3e01cfd909b7cda9bb2748fabdceea62e7f256c4612f","target":{"executorId":"local","projectPath":"/synthetic/project","agentId":"claude"},"name":"V1 migration sample","inputs":{},"inputsDigest":"inputs-1","program":{"name":"V1 migration sample","inputs":{},"actions":[{"id":"write","kind":"agent","prompt":"Write the sample.","settings":{},"choices":[],"forkSources":[],"signals":{}},{"id":"unrelated","kind":"agent","prompt":"Unused example.","settings":{},"choices":[],"forkSources":[],"signals":{}},{"id":"fix","kind":"agent","prompt":"Fix the sample.","settings":{},"choices":[],"forkSources":["unrelated"],"signals":{}},{"id":"review","kind":"user_decision","prompt":"Approve?","settings":{},"choices":[{"id":"approve","fields":{}},{"id":"fork","fields":{}}],"forkSources":[],"signals":{}}]},"consent":{"previewDigest":"preview-1","bypassConfirmed":false,"confirmedBy":"user-a","confirmedAt":"2025-01-02T00:00:00.000Z"},"targets":{"executors":["local"],"apiProviders":[]},"budget":{"launches":2,"perAction":{}}}',3,524,1,NULL,NULL,NULL,NULL,0,'2025-01-02T00:00:00.000Z','2025-01-02T00:00:00.000Z');
DELETE FROM sqlite_sequence;
INSERT INTO "sqlite_sequence" VALUES('workflow_attempts',1);
INSERT INTO "sqlite_sequence" VALUES('workflow_runs',1);
CREATE INDEX workflow_attempts_claimed ON workflow_attempts(run_id) WHERE status = 'claimed';
CREATE INDEX workflow_attempts_run ON workflow_attempts(run_id, sequence);
CREATE INDEX workflow_attempts_unknown ON workflow_attempts(sequence) WHERE status = 'unknown' AND late_outcome_json IS NULL;
CREATE INDEX workflow_operations_status ON workflow_operations(run_id, status);
CREATE INDEX workflow_runs_listing ON workflow_runs(archived, sequence DESC);
CREATE INDEX workflow_runs_live ON workflow_runs(status) WHERE status IN ('active','blocked');
PRAGMA user_version = 1;
COMMIT;
PRAGMA foreign_keys = ON;
