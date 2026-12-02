-- A-share trading calendar of kunlun-quote (MySQL 8.4).
--
-- Three append-only tables, written with INSERT IGNORE only: a row is never updated or deleted,
-- and every row has a natural key, so a resend, a buffer replay or a copy between databases
-- writes nothing twice.
--
-- quote_calendar_fetch records every request to an exchange site. quote_calendar_revision holds
-- the versions of each year: every change of a version's status (pending, applied, rejected,
-- superseded) is a new row with the same (market, year, revision), and the row with the latest
-- decided_us is the version's status. quote_calendar_override holds the emergency changes; a
-- revocation is a second row with the same id. calendar_version is the version of the effective
-- calendar a row produced (0 when it changed nothing); the service resumes from the largest one.
-- Dates are INT YYYYMMDD or JSON arrays of "YYYY-MM-DD"; times are UTC unix microseconds in
-- BIGINT columns named *_us. Every statement is safe to re-run because MySQL commits DDL
-- implicitly; the indexes are part of the table statements.

CREATE TABLE IF NOT EXISTS quote_calendar_fetch (
  fetched_us     BIGINT       NOT NULL,
  kind           VARCHAR(16)  COLLATE utf8mb4_bin NOT NULL,   -- sse_list | sse_notice | szse_month
  url            VARCHAR(512) NOT NULL,
  http_status    INT          NOT NULL,                       -- 0 = no answer
  bytes          BIGINT       NOT NULL,
  content_sha256 VARCHAR(71)  COLLATE utf8mb4_bin NOT NULL,   -- sha256:<hex>; '' without a body
  outcome        VARCHAR(16)  COLLATE utf8mb4_bin NOT NULL,   -- ok | unchanged | parse_failed | http_error | timeout
  detail         VARCHAR(512) NOT NULL,
  PRIMARY KEY (fetched_us, kind)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS quote_calendar_revision (
  market           VARCHAR(8)   COLLATE utf8mb4_bin NOT NULL,  -- cna
  year             INT          NOT NULL,
  revision         INT          NOT NULL,                      -- 1.. per (market, year)
  status           VARCHAR(16)  COLLATE utf8mb4_bin NOT NULL,  -- pending | applied | rejected | superseded
  source           VARCHAR(8)   COLLATE utf8mb4_bin NOT NULL,  -- sse | import | file
  source_url       VARCHAR(512) NOT NULL,
  notice_title     VARCHAR(256) NOT NULL,
  notice_date      INT          NOT NULL,                      -- YYYYMMDD; 0 = none
  content_sha256   VARCHAR(71)  COLLATE utf8mb4_bin NOT NULL,
  holidays         TEXT         NOT NULL,                      -- JSON array of weekday dates
  weekend_closures TEXT         NOT NULL,                      -- JSON array, record only
  cross_check      VARCHAR(20)  COLLATE utf8mb4_bin NOT NULL,
  diff             TEXT         NOT NULL,                      -- JSON {added, removed}
  replaced_source  VARCHAR(8)   NOT NULL,                      -- source of the version a source upgrade replaced; '' otherwise
  reason           VARCHAR(256) NOT NULL,
  decided_by       VARCHAR(64)  NOT NULL,                      -- auto | the admin's actor; '' while pending
  calendar_version BIGINT       NOT NULL,                      -- version this row produced; 0 = none
  created_us       BIGINT       NOT NULL,                      -- first row of the revision
  decided_us       BIGINT       NOT NULL,                      -- this row; equals created_us for pending
  PRIMARY KEY (market, year, revision, status),
  KEY ix_quote_calendar_revision_decided (decided_us)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS quote_calendar_override (
  id               BIGINT       NOT NULL,                      -- created_us of the override
  action           VARCHAR(8)   COLLATE utf8mb4_bin NOT NULL,  -- create | revoke
  market           VARCHAR(8)   COLLATE utf8mb4_bin NOT NULL,
  day              INT          NOT NULL,                      -- YYYYMMDD
  closed           SMALLINT     NOT NULL,                      -- 1 closed, 0 reopened
  reason           VARCHAR(256) NOT NULL,
  actor            VARCHAR(64)  NOT NULL,
  calendar_version BIGINT       NOT NULL,
  at_us            BIGINT       NOT NULL,
  PRIMARY KEY (id, action)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;
