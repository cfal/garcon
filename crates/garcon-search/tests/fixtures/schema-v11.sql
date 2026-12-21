PRAGMA auto_vacuum = INCREMENTAL;
PRAGMA user_version = 11;
PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;
CREATE TABLE search_chat_state (
  chat_id            TEXT PRIMARY KEY,
  transcript_view_id TEXT NOT NULL,
  status             TEXT NOT NULL CHECK(status IN ('pending', 'indexed', 'failed')),
  indexed_through    INTEGER NOT NULL CHECK(indexed_through >= 0),
  target_through     INTEGER NOT NULL CHECK(target_through >= 0),
  last_error_code    TEXT,
  updated_at         TEXT NOT NULL,
  CHECK(status <> 'indexed' OR indexed_through = target_through),
  CHECK(status <> 'pending' OR indexed_through <= target_through)
) WITHOUT ROWID, STRICT;
CREATE TABLE search_chunks (
  id                 INTEGER PRIMARY KEY,
  chat_id            TEXT NOT NULL REFERENCES search_chat_state(chat_id) ON DELETE CASCADE,
  transcript_view_id TEXT NOT NULL,
  ordinal            INTEGER NOT NULL,
  role               INTEGER NOT NULL CHECK(role IN (0, 1, 2, 3)),
  timestamp          TEXT CHECK(
    timestamp IS NULL OR length(CAST(timestamp AS BLOB)) <= 256
  ),
  body               TEXT NOT NULL,
  UNIQUE(chat_id, transcript_view_id, ordinal)
) STRICT;
CREATE VIRTUAL TABLE search_chunks_fts USING fts5(
  body,
  content='search_chunks',
  content_rowid='id',
  columnsize=0,
  tokenize='unicode61 remove_diacritics 2'
);
INSERT INTO search_chunks_fts(search_chunks_fts, rank) VALUES ('automerge', 4);
INSERT INTO search_chunks_fts(search_chunks_fts, rank) VALUES ('crisismerge', 1000);
INSERT INTO search_chunks_fts(search_chunks_fts, rank) VALUES ('rank', 'bm25(1.0)');
INSERT INTO search_chunks_fts(search_chunks_fts, rank) VALUES ('secure-delete', 1);
CREATE TRIGGER search_chunks_ad AFTER DELETE ON search_chunks BEGIN
  INSERT INTO search_chunks_fts(search_chunks_fts, rowid, body)
  VALUES ('delete', old.id, old.body);
END;
CREATE TRIGGER search_chunks_ai AFTER INSERT ON search_chunks BEGIN
  INSERT INTO search_chunks_fts(rowid, body)
  VALUES (new.id, new.body);
END;
CREATE TRIGGER search_chunks_au AFTER UPDATE OF body ON search_chunks BEGIN
  INSERT INTO search_chunks_fts(search_chunks_fts, rowid, body)
  VALUES ('delete', old.id, old.body);
  INSERT INTO search_chunks_fts(rowid, body)
  VALUES (new.id, new.body);
END;
INSERT INTO search_chat_state VALUES ('alpha', 'new', 'indexed', 3, 3, NULL, '2026-01-01T00:00:00.000Z');
INSERT INTO search_chat_state VALUES ('bravo', 'bravo-view', 'indexed', 9, 9, NULL, '2026-01-01T00:00:00.000Z');
INSERT INTO search_chat_state VALUES ('failure', 'failure-view', 'failed', 1, 3, 'SEARCH_SOURCE_FAILED', '2026-01-01T00:00:00.000Z');
INSERT INTO search_chat_state VALUES ('sparse', 'sparse-view', 'pending', 4, 5, NULL, '2026-01-01T00:00:00.000Z');
INSERT INTO search_chunks VALUES (1, 'alpha', 'new', 2, 1, '2026-01-01T00:00:00Z', 'Quartz cafe café');
INSERT INTO search_chunks VALUES (2, 'alpha', 'new', 3, 1, '2026-01-01T00:00:00Z', 'Quartz quartz #731');
INSERT INTO search_chunks VALUES (3, 'bravo', 'bravo-view', 1, 0, '2026-01-01T00:00:00.000Z', 'alpha bravo ledger uniform papa mike november hotel quebec victor hotel echo whiskey papa foxtrot lima india quebec india ledger hotel server foxtrot echo echo india quebec whiskey charlie search quebec sierra uniform transcript sierra search yankee bravo foxtrot kilo mike alpha charlie xray lima mike oscar transcript quartz');
INSERT INTO search_chunks VALUES (4, 'bravo', 'bravo-view', 2, 1, '2026-01-01T00:00:00.000Z', 'victor uniform juliett kilo echo delta search juliett foxtrot sierra kilo bravo uniform search quebec yankee tango search delta papa tango server transcript zulu romeo transcript ledger quebec yankee alpha papa juliett victor quebec whiskey ledger quebec yankee mike tango whiskey quebec juliett hotel alpha alpha transcript');
INSERT INTO search_chunks VALUES (5, 'bravo', 'bravo-view', 3, 0, '2026-01-01T00:00:00.000Z', 'zulu sierra alpha sierra romeo victor ledger india ledger tango yankee sierra yankee echo ledger papa romeo echo lima golf yankee zulu whiskey tango ledger sierra whiskey transcript oscar golf romeo xray zulu foxtrot quebec oscar papa foxtrot hotel november oscar foxtrot alpha foxtrot alpha delta server ledger bravo foxtrot');
INSERT INTO search_chunks VALUES (6, 'bravo', 'bravo-view', 4, 1, '2026-01-01T00:00:00.000Z', 'mike oscar victor lima kilo xray victor yankee papa xray mike quebec india papa xray charlie hotel yankee yankee xray mike kilo search hotel kilo oscar yankee mike ledger quebec november kilo quebec india server romeo ledger zulu oscar november uniform search quebec tango echo uniform lima sierra zulu lima india charlie');
INSERT INTO search_chunks VALUES (7, 'bravo', 'bravo-view', 5, 0, '2026-01-01T00:00:00.000Z', 'uniform victor transcript juliett hotel charlie victor search xray yankee transcript golf ledger india quebec lima victor whiskey sierra victor sierra romeo india yankee oscar echo victor november quebec quebec server transcript echo delta india papa lima search zulu papa search india oscar search uniform xray kilo search');
INSERT INTO search_chunks VALUES (8, 'bravo', 'bravo-view', 6, 1, '2026-01-01T00:00:00.000Z', 'ledger zulu alpha foxtrot whiskey delta charlie search india romeo hotel xray victor bravo november ledger charlie charlie lima xray uniform india oscar delta oscar november quebec foxtrot xray juliett uniform yankee bravo foxtrot victor server india zulu tango juliett charlie delta ledger uniform hotel papa charlie papa');
INSERT INTO search_chunks VALUES (9, 'bravo', 'bravo-view', 7, 0, '2026-01-01T00:00:00.000Z', 'mike xray echo whiskey foxtrot hotel golf server alpha bravo transcript search oscar romeo victor foxtrot papa charlie romeo victor zulu charlie romeo lima bravo search india echo india kilo xray yankee zulu xray victor zulu tango victor uniform juliett mike tango juliett hotel oscar romeo uniform mike victor hotel whiskey');
INSERT INTO search_chunks VALUES (10, 'bravo', 'bravo-view', 8, 1, '2026-01-01T00:00:00.000Z', 'papa november lima yankee delta quebec quebec tango sierra charlie mike transcript victor papa uniform juliett ledger bravo whiskey november golf oscar golf zulu ledger quebec transcript echo oscar foxtrot bravo victor whiskey golf alpha oscar tango juliett quebec transcript india quebec uniform juliett delta tango delta quartz');
INSERT INTO search_chunks VALUES (11, 'bravo', 'bravo-view', 9, 0, '2026-01-01T00:00:00.000Z', 'quebec november uniform yankee whiskey romeo xray papa whiskey sierra sierra romeo uniform whiskey victor server zulu uniform sierra echo hotel ledger golf search bravo whiskey papa yankee india foxtrot juliett victor tango juliett delta juliett transcript charlie echo hotel victor alpha victor alpha ledger papa ledger');
INSERT INTO search_chunks VALUES (12, 'failure', 'failure-view', 1, 1, '2026-01-01T00:00:00Z', 'Quartz retained but failed');
INSERT INTO search_chunks VALUES (13, 'alpha', 'new', 4, 1, NULL, 'synthetic deleted row');
DELETE FROM search_chunks WHERE id = 13;
INSERT INTO search_chunks_fts(search_chunks_fts, rank) VALUES ('merge', 64);
