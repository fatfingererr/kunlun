-- Log and audit events (SQLite).
--
-- Same tables, columns, and keys as migrations/mysql/0001_log_audit.sql. Integer columns are
-- INTEGER and text columns are TEXT; SQLite compares text with the BINARY collation, which
-- matches the utf8mb4_bin identifier columns on MySQL. Times are UTC unix microseconds in
-- columns named *_us; (boot_id, seq) is the deduplication key. Unsigned values keep their bit
-- pattern as signed 64-bit integers, as on MySQL.

CREATE TABLE IF NOT EXISTS log_event (
  id           INTEGER PRIMARY KEY AUTOINCREMENT,
  boot_id      INTEGER NOT NULL,                              -- reporter process identity
  seq          INTEGER NOT NULL,                              -- increasing within one boot_id
  ts_us        INTEGER NOT NULL,                              -- event time
  received_us  INTEGER NOT NULL,                              -- time kunlun-data received it
  service      TEXT    NOT NULL,                              -- e.g. account
  instance_id  INTEGER NULL,
  source       TEXT    NOT NULL,                              -- e.g. account_order
  level        INTEGER NOT NULL,                              -- 0 TRACE ... 5 FATAL
  text         TEXT    NOT NULL,
  context      TEXT    NULL,
  truncated    INTEGER NOT NULL DEFAULT 0,                    -- 1 when text or context was cut to max_text_bytes
  full_account TEXT    NULL,
  session_id   INTEGER NULL,
  order_id     INTEGER NULL,
  CONSTRAINT uk_log_dedup UNIQUE (boot_id, seq)
);
CREATE INDEX IF NOT EXISTS idx_log_ts ON log_event (ts_us);
CREATE INDEX IF NOT EXISTS idx_log_source_ts ON log_event (source, ts_us);
CREATE INDEX IF NOT EXISTS idx_log_account_ts ON log_event (full_account, ts_us);

CREATE TABLE IF NOT EXISTS audit_event (
  id           INTEGER PRIMARY KEY AUTOINCREMENT,
  boot_id      INTEGER NOT NULL,
  seq          INTEGER NOT NULL,
  ts_us        INTEGER NOT NULL,
  received_us  INTEGER NOT NULL,
  service      TEXT    NOT NULL,
  kind         TEXT    NOT NULL,                              -- login, order_accepted, market_halt ...
  full_account TEXT    NULL,
  session_id   INTEGER NULL,
  order_id     INTEGER NULL,
  detail_json  TEXT    NULL,
  CONSTRAINT uk_audit_dedup UNIQUE (boot_id, seq)
);
CREATE INDEX IF NOT EXISTS idx_audit_ts ON audit_event (ts_us);
CREATE INDEX IF NOT EXISTS idx_audit_account_ts ON audit_event (full_account, ts_us);
CREATE INDEX IF NOT EXISTS idx_audit_kind_ts ON audit_event (kind, ts_us);
