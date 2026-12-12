CREATE TABLE transcript_views (
  view_seq                       INTEGER PRIMARY KEY AUTOINCREMENT,
  view_id                        TEXT NOT NULL UNIQUE,
  status                         TEXT NOT NULL CHECK (status IN ('current', 'staging')),
  created_at                     TEXT NOT NULL,
  content_start_ordinal          INTEGER NOT NULL,
  last_provider_activity_ordinal INTEGER,
  last_provider_activity_at      TEXT
) STRICT;

CREATE UNIQUE INDEX transcript_one_current
  ON transcript_views(status)
  WHERE status = 'current';

CREATE TABLE transcript_rows (
  id                INTEGER PRIMARY KEY,
  kind              TEXT NOT NULL,
  at                TEXT NOT NULL,
  client_message_id TEXT,
  payload_bytes     INTEGER NOT NULL,
  payload_json      TEXT NOT NULL
) STRICT;

CREATE TABLE transcript_blocks (
  id            INTEGER PRIMARY KEY,
  end_ordinal   INTEGER NOT NULL,
  raw_bytes     INTEGER NOT NULL,
  max_row_bytes INTEGER NOT NULL,
  payload_zstd  BLOB NOT NULL
) STRICT;

CREATE TABLE transcript_submissions (
  view_seq          INTEGER NOT NULL
                    REFERENCES transcript_views(view_seq) ON DELETE CASCADE,
  ordinal           INTEGER NOT NULL,
  client_message_id TEXT NOT NULL,
  PRIMARY KEY (view_seq, ordinal)
) WITHOUT ROWID, STRICT;

CREATE UNIQUE INDEX transcript_submission
  ON transcript_submissions(view_seq, client_message_id);

CREATE TABLE transcript_sessions (
  view_seq INTEGER NOT NULL
           REFERENCES transcript_views(view_seq) ON DELETE CASCADE,
  ordinal  INTEGER NOT NULL,
  PRIMARY KEY (view_seq, ordinal)
) WITHOUT ROWID, STRICT;

CREATE TABLE transcript_ticket_outcomes (
  view_seq        INTEGER NOT NULL
                  REFERENCES transcript_views(view_seq) ON DELETE CASCADE,
  request_view_id TEXT NOT NULL,
  request_ordinal INTEGER NOT NULL,
  ordinal         INTEGER NOT NULL,
  PRIMARY KEY (view_seq, request_view_id, request_ordinal, ordinal)
) WITHOUT ROWID, STRICT;

CREATE TABLE transcript_preamble_boundaries (
  view_seq           INTEGER NOT NULL
                     REFERENCES transcript_views(view_seq) ON DELETE CASCADE,
  boundary_kind      TEXT NOT NULL,
  ownership_epoch    TEXT NOT NULL,
  ordinal            INTEGER NOT NULL,
  selection_revision INTEGER,
  PRIMARY KEY (view_seq, boundary_kind, ownership_epoch, ordinal)
) WITHOUT ROWID, STRICT;

CREATE TABLE transcript_activity_markers (
  view_seq INTEGER NOT NULL
           REFERENCES transcript_views(view_seq) ON DELETE CASCADE,
  ordinal  INTEGER NOT NULL,
  outcome  TEXT CHECK (outcome IN ('finished', 'failed', 'interrupted')),
  PRIMARY KEY (view_seq, ordinal)
) WITHOUT ROWID, STRICT;

CREATE TABLE ledger_migration_receipt (
  singleton             INTEGER PRIMARY KEY CHECK (singleton = 1),
  view_id               TEXT NOT NULL,
  content_start_ordinal INTEGER NOT NULL,
  row_count             INTEGER NOT NULL,
  rows_sha256           TEXT NOT NULL,
  migrated_at           TEXT NOT NULL
) STRICT;

CREATE TRIGGER transcript_view_storage_cleanup
  AFTER DELETE ON transcript_views
BEGIN
  DELETE FROM transcript_rows
    WHERE id BETWEEN (old.view_seq << 32) AND ((old.view_seq << 32) | 4294967295);
  DELETE FROM transcript_blocks
    WHERE id BETWEEN (old.view_seq << 32) AND ((old.view_seq << 32) | 4294967295);
END;
