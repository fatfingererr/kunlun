-- Log and audit events (MySQL 8.4).
--
-- Times are UTC unix microseconds in BIGINT columns named *_us. Identifier columns use
-- utf8mb4_bin so that comparisons are case-sensitive, as they are in SQLite. (boot_id, seq) is
-- the deduplication key: a reporter draws a new boot_id at every start and numbers its events
-- with seq, so a resent batch is dropped by the unique key. Unsigned values (seq, instance_id,
-- session_id, order_id) keep their bit pattern in the signed column of the same width, so every
-- value up to the signed maximum is stored as itself. Every statement is safe to re-run because
-- MySQL commits DDL implicitly.

CREATE TABLE IF NOT EXISTS log_event (
  id           BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY,
  boot_id      BIGINT       NOT NULL,                         -- reporter process identity
  seq          BIGINT       NOT NULL,                         -- increasing within one boot_id
  ts_us        BIGINT       NOT NULL,                         -- event time
  received_us  BIGINT       NOT NULL,                         -- time kunlun-data received it
  service      VARCHAR(32)  COLLATE utf8mb4_bin NOT NULL,     -- e.g. account
  instance_id  INT          NULL,
  source       VARCHAR(64)  COLLATE utf8mb4_bin NOT NULL,     -- e.g. account_order
  level        SMALLINT     NOT NULL,                         -- 0 TRACE ... 5 FATAL
  text         MEDIUMTEXT   NOT NULL,
  context      MEDIUMTEXT   NULL,
  truncated    SMALLINT     NOT NULL DEFAULT 0,               -- 1 when text or context was cut to max_text_bytes
  full_account CHAR(11)     COLLATE utf8mb4_bin NULL,
  session_id   BIGINT       NULL,
  order_id     BIGINT       NULL,
  UNIQUE KEY uk_log_dedup (boot_id, seq),
  KEY idx_log_ts (ts_us),
  KEY idx_log_source_ts (source, ts_us),
  KEY idx_log_account_ts (full_account, ts_us)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS audit_event (
  id           BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY,
  boot_id      BIGINT       NOT NULL,
  seq          BIGINT       NOT NULL,
  ts_us        BIGINT       NOT NULL,
  received_us  BIGINT       NOT NULL,
  service      VARCHAR(32)  COLLATE utf8mb4_bin NOT NULL,
  kind         VARCHAR(32)  COLLATE utf8mb4_bin NOT NULL,     -- login, order_accepted, market_halt ...
  full_account CHAR(11)     COLLATE utf8mb4_bin NULL,
  session_id   BIGINT       NULL,
  order_id     BIGINT       NULL,
  detail_json  MEDIUMTEXT   NULL,
  UNIQUE KEY uk_audit_dedup (boot_id, seq),
  KEY idx_audit_ts (ts_us),
  KEY idx_audit_account_ts (full_account, ts_us),
  KEY idx_audit_kind_ts (kind, ts_us)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;
