PRAGMA user_version = 0;
PRAGMA foreign_keys = OFF;
BEGIN TRANSACTION;
CREATE TABLE review_meta (
  singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
  revision INTEGER NOT NULL
) STRICT;
INSERT INTO "review_meta" VALUES(1,2);
CREATE TABLE review_pulls (
  repository_id TEXT NOT NULL REFERENCES review_repositories(id) ON DELETE CASCADE,
  number INTEGER NOT NULL,
  revision INTEGER NOT NULL DEFAULT 0,
  closed_at TEXT,
  PRIMARY KEY (repository_id, number)
) STRICT;
INSERT INTO "review_pulls" VALUES('repository-1',7,1,NULL);
CREATE TABLE review_repositories (
  id TEXT PRIMARY KEY,
  payload_json TEXT NOT NULL,
  scan_json TEXT NOT NULL,
  pulls_json TEXT NOT NULL,
  executor_id TEXT NOT NULL,
  repository_host TEXT NOT NULL,
  repository_name TEXT NOT NULL
) STRICT;
INSERT INTO "review_repositories" VALUES('repository-1','{"id":"repository-1","target":{"type":"new-chat","agentId":"claude","projectPath":"/work/app","model":"fixture-model","apiProviderId":null,"modelEndpointId":null,"modelProtocol":null,"permissionMode":"plan","thinkingMode":"none","agentSettingsById":{},"tags":[],"preambleChoice":{"mode":"defaults"}},"settings":{"autoReview":false,"onlyWhenReviewRequested":false,"filters":{"skipDrafts":true,"trustedAuthorsOnly":true,"baseBranches":[],"includeLabels":[],"excludeLabels":[],"maxChangedLines":5000},"debounceMinutes":5,"autoPost":false,"prompt":"","maxAttemptsPerCommit":2,"dailyReviewLimit":20},"nameWithOwner":"example/app","url":"https://github.com/example/app","viewerLogin":"viewer","createdAt":"2026-01-01T00:00:00.000Z","updatedAt":"2026-01-01T00:00:00.000Z"}','{"status":"ok","scannedAt":"2026-01-01T00:00:00.000Z","message":null}','[{"number":7,"title":"Change","state":"open","isDraft":false,"author":"author","headRefName":"feature","baseRefName":"main","additions":10,"deletions":2,"changedFiles":1,"createdAt":"2026-01-01T00:00:00.000Z","updatedAt":"2026-01-01T00:00:00.000Z","url":"https://github.com/example/app/pull/7","reviewDecision":null,"checksState":"none","headRefOid":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","isCrossRepository":false,"authorAssociation":"member","authorIsBot":false,"authoredByViewer":false,"labels":[],"reviewRequest":null}]','local','github.com','example/app');
CREATE TABLE review_runs (
  id TEXT PRIMARY KEY,
  repository_id TEXT NOT NULL REFERENCES review_repositories(id) ON DELETE CASCADE,
  number INTEGER NOT NULL,
  head_sha TEXT NOT NULL,
  state TEXT NOT NULL CHECK (state IN ('queued','reviewing','needs-input','completed','outdated','failed','stopped','interrupted')),
  created_at TEXT NOT NULL,
  payload_json TEXT NOT NULL,
  review TEXT,
  reviewed_sha TEXT GENERATED ALWAYS AS (json_extract(payload_json, '$.reviewedSha')) VIRTUAL,
  trigger TEXT GENERATED ALWAYS AS (json_extract(payload_json, '$.trigger')) VIRTUAL,
  chat_id TEXT GENERATED ALWAYS AS (json_extract(payload_json, '$.chatId')) VIRTUAL,
  chat_archived INTEGER GENERATED ALWAYS AS (json_extract(payload_json, '$.chatArchived')) VIRTUAL
) STRICT;
INSERT INTO "review_runs" VALUES('run-1','repository-1',7,'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa','queued','2026-01-01T00:00:00.000Z','{"title":"Change","reviewedSha":null,"trigger":"auto","message":null,"chatId":null,"turnId":null,"startedAt":null,"finishedAt":null,"post":{"actor":null,"status":"none","commentUrl":null,"postedAt":null,"message":null},"chatArchived":false}',NULL);
CREATE UNIQUE INDEX review_repositories_identity ON review_repositories(executor_id, repository_host, repository_name);
CREATE INDEX review_pulls_open ON review_pulls(repository_id, number) WHERE closed_at IS NULL;
CREATE INDEX review_pulls_closed ON review_pulls(repository_id, closed_at, number) WHERE closed_at IS NOT NULL;
CREATE INDEX review_runs_pull ON review_runs(repository_id, number, created_at);
CREATE INDEX review_runs_head ON review_runs(repository_id, number, head_sha);
CREATE INDEX review_runs_reviewed ON review_runs(repository_id, number, reviewed_sha);
CREATE INDEX review_runs_recent ON review_runs(created_at);
CREATE INDEX review_runs_state ON review_runs(state);
CREATE INDEX review_runs_active ON review_runs(repository_id, number) WHERE state IN ('queued','reviewing','needs-input');
CREATE INDEX review_runs_completed ON review_runs(repository_id, number, reviewed_sha) WHERE state = 'completed';
CREATE INDEX review_runs_auto ON review_runs(repository_id, json_extract(payload_json, '$.startedAt')) WHERE trigger = 'auto';
CREATE INDEX review_runs_queued_auto ON review_runs(repository_id) WHERE trigger = 'auto' AND state = 'queued';
CREATE INDEX review_runs_chat ON review_runs(chat_id) WHERE chat_id IS NOT NULL;
CREATE INDEX review_runs_unknown_post ON review_runs(repository_id) WHERE json_extract(payload_json, '$.post.status') = 'unknown';
CREATE INDEX review_runs_post_recovery ON review_runs(created_at) WHERE (json_extract(payload_json, '$.post.status') = 'unknown'
  OR (json_extract(payload_json, '$.post.status') = 'posted' AND json_extract(payload_json, '$.post.message') IS NOT NULL));
CREATE INDEX review_runs_archive ON review_runs(repository_id, number)
  WHERE chat_id IS NOT NULL AND chat_archived = 0 AND state NOT IN ('queued','reviewing','needs-input');
CREATE INDEX review_runs_prunable ON review_runs(repository_id, number)
  WHERE (chat_id IS NULL OR chat_archived = 1) AND state NOT IN ('queued','reviewing','needs-input')
    AND NOT (json_extract(payload_json, '$.post.status') = 'unknown'
  OR (json_extract(payload_json, '$.post.status') = 'posted' AND json_extract(payload_json, '$.post.message') IS NOT NULL));
CREATE TRIGGER review_runs_revision_insert
  AFTER INSERT ON review_runs BEGIN
    UPDATE review_pulls SET revision = revision + 1
      WHERE repository_id = NEW.repository_id AND number = NEW.number;
  END;
CREATE TRIGGER review_runs_revision_update
  AFTER UPDATE ON review_runs BEGIN
    UPDATE review_pulls SET revision = revision + 1
      WHERE repository_id = NEW.repository_id AND number = NEW.number;
  END;
CREATE TRIGGER review_runs_revision_delete
  AFTER DELETE ON review_runs BEGIN
    UPDATE review_pulls SET revision = revision + 1
      WHERE repository_id = OLD.repository_id AND number = OLD.number;
  END;
COMMIT;
PRAGMA foreign_keys = ON;
