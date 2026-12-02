-- A-share trading calendar of kunlun-quote (SQLite).
--
-- Same tables, columns, and keys as migrations/mysql/0003_quote_calendar.sql: three append-only
-- tables written with INSERT OR IGNORE only, every row with a natural key; a change of a
-- version's status is a new revision row, a revocation a second override row with the same id.
-- Dates are INTEGER YYYYMMDD or JSON arrays of "YYYY-MM-DD"; times are UTC unix microseconds.

CREATE TABLE IF NOT EXISTS quote_calendar_fetch (
  fetched_us     INTEGER NOT NULL,
  kind           TEXT    NOT NULL,   -- sse_list | sse_notice | szse_month
  url            TEXT    NOT NULL,
  http_status    INTEGER NOT NULL,   -- 0 = no answer
  bytes          INTEGER NOT NULL,
  content_sha256 TEXT    NOT NULL,   -- sha256:<hex>; '' without a body
  outcome        TEXT    NOT NULL,   -- ok | unchanged | parse_failed | http_error | timeout
  detail         TEXT    NOT NULL,
  PRIMARY KEY (fetched_us, kind)
);

CREATE TABLE IF NOT EXISTS quote_calendar_revision (
  market           TEXT    NOT NULL,   -- cna
  year             INTEGER NOT NULL,
  revision         INTEGER NOT NULL,   -- 1.. per (market, year)
  status           TEXT    NOT NULL,   -- pending | applied | rejected | superseded
  source           TEXT    NOT NULL,   -- sse | import | file
  source_url       TEXT    NOT NULL,
  notice_title     TEXT    NOT NULL,
  notice_date      INTEGER NOT NULL,   -- YYYYMMDD; 0 = none
  content_sha256   TEXT    NOT NULL,
  holidays         TEXT    NOT NULL,   -- JSON array of weekday dates
  weekend_closures TEXT    NOT NULL,   -- JSON array, record only
  cross_check      TEXT    NOT NULL,
  diff             TEXT    NOT NULL,   -- JSON {added, removed}
  replaced_source  TEXT    NOT NULL,   -- source of the version a source upgrade replaced; '' otherwise
  reason           TEXT    NOT NULL,
  decided_by       TEXT    NOT NULL,   -- auto | the admin's actor; '' while pending
  calendar_version INTEGER NOT NULL,   -- version this row produced; 0 = none
  created_us       INTEGER NOT NULL,   -- first row of the revision
  decided_us       INTEGER NOT NULL,   -- this row; equals created_us for pending
  PRIMARY KEY (market, year, revision, status)
);
CREATE INDEX IF NOT EXISTS ix_quote_calendar_revision_decided ON quote_calendar_revision (decided_us);

CREATE TABLE IF NOT EXISTS quote_calendar_override (
  id               INTEGER NOT NULL,   -- created_us of the override
  action           TEXT    NOT NULL,   -- create | revoke
  market           TEXT    NOT NULL,
  day              INTEGER NOT NULL,   -- YYYYMMDD
  closed           INTEGER NOT NULL,   -- 1 closed, 0 reopened
  reason           TEXT    NOT NULL,
  actor            TEXT    NOT NULL,
  calendar_version INTEGER NOT NULL,
  at_us            INTEGER NOT NULL,
  PRIMARY KEY (id, action)
);
