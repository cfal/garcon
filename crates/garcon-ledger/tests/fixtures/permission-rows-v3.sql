PRAGMA user_version = 3;
PRAGMA foreign_keys = OFF;
BEGIN TRANSACTION;
CREATE TABLE transcript_rows (
        view_id           TEXT NOT NULL
                          REFERENCES transcript_views(view_id) ON DELETE CASCADE,
        ordinal           INTEGER NOT NULL,
        kind              TEXT NOT NULL,
        at                TEXT NOT NULL,
        client_message_id TEXT,
        payload_json      TEXT NOT NULL,
        PRIMARY KEY (view_id, ordinal)
      ) WITHOUT ROWID, STRICT;
INSERT INTO "transcript_rows" VALUES('synthetic-view',1,'permission-requested','2026-11-28T09:00:00.000Z',NULL,'{"providerMeta":{"a":1,"big":9007199254740992,"exp":1e+21,"fraction":1e-7},"value":{"incarnation":"11111111-1111-4111-8111-111111111111","kind":"requested","options":[{"id":"allow","label":"Allow"}],"reason":"Synthetic approval reason","requestedTool":{"command":"pwd","timestamp":"2026-11-28T09:00:00.000Z","toolId":"synthetic-tool","type":"bash-tool-use"}}}');
INSERT INTO "transcript_rows" VALUES('synthetic-view',2,'user-input','2026-11-28T09:00:00.000Z','synthetic-submission','{"providerMeta":null,"value":{"attachments":[],"clientMessageId":"synthetic-submission","message":{"content":"Synthetic user input","timestamp":"2026-11-28T09:00:00.000Z","type":"user-message"},"preambleBoundary":null,"preamblePrefixReceipt":null,"steer":false}}');
INSERT INTO "transcript_rows" VALUES('synthetic-view',3,'notice','2026-11-28T09:00:00.000Z','synthetic-notice','{"providerMeta":null,"value":{"detail":{"clientMessageId":"synthetic-notice","disclosure":"collapsed","format":"markdown","presentation":{"customStyle":{"darkAccent":"#ffffff","lightAccent":"#000000"},"style":"custom"},"title":"Synthetic title","type":"cli-row"},"message":"**Synthetic note**"}}');
CREATE TABLE transcript_views (
        view_id               TEXT PRIMARY KEY,
        status                TEXT NOT NULL CHECK (status IN ('current', 'staging')),
        created_at            TEXT NOT NULL,
        content_start_ordinal INTEGER NOT NULL
      ) STRICT;
INSERT INTO "transcript_views" VALUES('synthetic-view','current','2026-11-28T09:00:00.000Z',1);
CREATE UNIQUE INDEX transcript_one_current
        ON transcript_views(status)
        WHERE status = 'current';
CREATE UNIQUE INDEX transcript_submission
        ON transcript_rows(view_id, client_message_id)
        WHERE client_message_id IS NOT NULL;
CREATE INDEX transcript_ticket_outcome_correlation ON transcript_rows (
    view_id,
    json_extract(payload_json, '$.value.detail.requestViewId'),
    json_extract(payload_json, '$.value.detail.requestOrdinal'),
    ordinal
  ) WHERE kind = 'notice'
  AND json_extract(payload_json, '$.value.detail.type') = 'ticket-command-outcome'
;
CREATE INDEX transcript_session_rows ON transcript_rows (view_id, ordinal)
  WHERE kind = 'session'
;
COMMIT;
PRAGMA foreign_keys = ON;
