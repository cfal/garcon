PRAGMA user_version = 1;
PRAGMA foreign_keys = OFF;
BEGIN TRANSACTION;
CREATE TABLE ticket_activity (
  sequence INTEGER PRIMARY KEY AUTOINCREMENT,
  ticket_number INTEGER NOT NULL REFERENCES tickets(number),
  operation_key TEXT NOT NULL,
  payload_json TEXT NOT NULL
) STRICT;
INSERT INTO "ticket_activity" VALUES(1,1,'["http","[\"principal\",\"authenticated\",\"fixture-owner\"]","00000000-0000-4000-8000-000000000001"]','{"action":"created","ticket":{"id":"G-1","number":1,"revision":1,"title":"Bun ticket","description":"","project":"project","status":"open","resolution":null,"priority":2,"labels":["alpha","beta"],"assignee":{"kind":"user","ownerKey":"fixture-owner"},"parentId":null,"createdAt":"2025-01-02T00:00:00.000Z","updatedAt":"2025-01-02T00:00:00.000Z","createdBy":{"kind":"user","username":"fixture-user","principalMode":"authenticated","declaredChatId":null}},"sequence":1,"ticketId":"G-1","at":"2025-01-02T00:00:00.000Z","actor":{"kind":"user","username":"fixture-user","principalMode":"authenticated","declaredChatId":null},"source":null}');
INSERT INTO "ticket_activity" VALUES(2,1,'["http","[\"principal\",\"authenticated\",\"fixture-owner\"]","00000000-0000-4000-8000-000000000002"]','{"action":"comment-added","commentId":"77777777-7777-4777-8777-777777777777","before":null,"after":"Original comment","sequence":2,"ticketId":"G-1","at":"2025-01-02T00:00:00.000Z","actor":{"kind":"user","username":"fixture-user","principalMode":"authenticated","declaredChatId":null},"source":null}');
CREATE TABLE ticket_comments (
  id TEXT PRIMARY KEY,
  ticket_number INTEGER NOT NULL REFERENCES tickets(number),
  sequence INTEGER NOT NULL,
  revision INTEGER NOT NULL,
  authority_key TEXT NOT NULL,
  deleted_at TEXT,
  payload_json TEXT NOT NULL,
  UNIQUE(ticket_number, sequence)
) STRICT;
INSERT INTO "ticket_comments" VALUES('77777777-7777-4777-8777-777777777777',1,1,1,'["principal","authenticated","fixture-owner"]',NULL,'{"id":"77777777-7777-4777-8777-777777777777","ticketId":"G-1","sequence":1,"revision":1,"body":"Original comment","author":{"kind":"user","username":"fixture-user","principalMode":"authenticated","declaredChatId":null},"createdAt":"2025-01-02T00:00:00.000Z","updatedAt":"2025-01-02T00:00:00.000Z","deletedAt":null}');
CREATE TABLE ticket_labels (
  ticket_number INTEGER NOT NULL REFERENCES tickets(number),
  label TEXT NOT NULL,
  PRIMARY KEY (ticket_number, label)
) WITHOUT ROWID, STRICT;
INSERT INTO "ticket_labels" VALUES(1,'alpha');
INSERT INTO "ticket_labels" VALUES(1,'beta');
CREATE TABLE ticket_links (
  source_number INTEGER NOT NULL REFERENCES tickets(number),
  target_number INTEGER NOT NULL REFERENCES tickets(number),
  kind TEXT NOT NULL CHECK (kind IN ('blocks','related')),
  CHECK (source_number <> target_number),
  PRIMARY KEY (source_number, target_number, kind)
) WITHOUT ROWID, STRICT;
CREATE TABLE ticket_meta (
  singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
  store_id TEXT NOT NULL UNIQUE,
  revision INTEGER NOT NULL
) STRICT;
INSERT INTO "ticket_meta" VALUES(1,'55555555-5555-4555-8555-555555555555',2);
CREATE TABLE ticket_operations (
  operation_key TEXT PRIMARY KEY,
  fingerprint TEXT NOT NULL,
  result_json TEXT NOT NULL
) STRICT;
INSERT INTO "ticket_operations" VALUES('["http","[\"principal\",\"authenticated\",\"fixture-owner\"]","00000000-0000-4000-8000-000000000001"]','730982c967728eb3e0f5dd635fca7a4c176e26f8beeecd7700f5084ef8ab358d','{"success":true,"storeId":"55555555-5555-4555-8555-555555555555","collectionRevision":1,"ticket":{"id":"G-1","number":1,"revision":1,"title":"Bun ticket","description":"","project":"project","status":"open","resolution":null,"priority":2,"labels":["alpha","beta"],"assignee":{"kind":"user","ownerKey":"fixture-owner"},"parentId":null,"createdAt":"2025-01-02T00:00:00.000Z","updatedAt":"2025-01-02T00:00:00.000Z","createdBy":{"kind":"user","username":"fixture-user","principalMode":"authenticated","declaredChatId":null}}}');
INSERT INTO "ticket_operations" VALUES('["http","[\"principal\",\"authenticated\",\"fixture-owner\"]","00000000-0000-4000-8000-000000000002"]','077d8522b28977fd2517f7c1bffe104b558458ed68ba5571f8ac84147733d67e','{"success":true,"storeId":"55555555-5555-4555-8555-555555555555","collectionRevision":2,"ticket":{"id":"G-1","number":1,"revision":1,"title":"Bun ticket","description":"","project":"project","status":"open","resolution":null,"priority":2,"labels":["alpha","beta"],"assignee":{"kind":"user","ownerKey":"fixture-owner"},"parentId":null,"createdAt":"2025-01-02T00:00:00.000Z","updatedAt":"2025-01-02T00:00:00.000Z","createdBy":{"kind":"user","username":"fixture-user","principalMode":"authenticated","declaredChatId":null}},"comment":{"id":"77777777-7777-4777-8777-777777777777","ticketId":"G-1","sequence":1,"revision":1,"body":"Original comment","author":{"kind":"user","username":"fixture-user","principalMode":"authenticated","declaredChatId":null},"createdAt":"2025-01-02T00:00:00.000Z","updatedAt":"2025-01-02T00:00:00.000Z","deletedAt":null}}');
CREATE TABLE tickets (
  number INTEGER PRIMARY KEY AUTOINCREMENT,
  revision INTEGER NOT NULL,
  project TEXT NOT NULL,
  status TEXT NOT NULL CHECK (status IN ('open','in-progress','in-review','closed')),
  resolution TEXT CHECK (resolution IN ('done','canceled')),
  priority INTEGER NOT NULL CHECK (priority BETWEEN 0 AND 3),
  assignee_key TEXT,
  parent_number INTEGER REFERENCES tickets(number),
  payload_json TEXT NOT NULL,
  CHECK ((status = 'closed' AND resolution IS NOT NULL) OR (status <> 'closed' AND resolution IS NULL))
) STRICT;
INSERT INTO "tickets" VALUES(1,1,'project','open',NULL,2,'user:fixture-owner',NULL,'{"id":"G-1","number":1,"revision":1,"title":"Bun ticket","description":"","project":"project","status":"open","resolution":null,"priority":2,"labels":["alpha","beta"],"assignee":{"kind":"user","ownerKey":"fixture-owner"},"parentId":null,"createdAt":"2025-01-02T00:00:00.000Z","updatedAt":"2025-01-02T00:00:00.000Z","createdBy":{"kind":"user","username":"fixture-user","principalMode":"authenticated","declaredChatId":null}}');
CREATE INDEX tickets_project_status ON tickets(project, status, number DESC);
CREATE INDEX tickets_status ON tickets(status, number DESC);
CREATE INDEX tickets_assignee ON tickets(assignee_key, number DESC);
CREATE INDEX tickets_parent ON tickets(parent_number, number DESC);
CREATE INDEX ticket_labels_lookup ON ticket_labels(label, ticket_number DESC);
CREATE INDEX ticket_links_target ON ticket_links(target_number, kind, source_number);
CREATE INDEX ticket_comments_visible ON ticket_comments(ticket_number, sequence DESC) WHERE deleted_at IS NULL;
CREATE INDEX ticket_activity_page ON ticket_activity(ticket_number, sequence DESC);
DELETE FROM "sqlite_sequence";
INSERT INTO "sqlite_sequence" VALUES('tickets',1);
INSERT INTO "sqlite_sequence" VALUES('ticket_activity',2);
COMMIT;
PRAGMA foreign_keys = ON;
