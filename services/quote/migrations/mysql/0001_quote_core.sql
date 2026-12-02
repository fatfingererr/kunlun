-- Subscriptions, subscribers, and the fetch log of kunlun-quote (MySQL 8.4).
--
-- A subscription is keyed by (subscriber, market, symbol) and lasts until it is removed, by its
-- subscriber (remove, or a sync that leaves it out) or by an operator; there is no expiry column.
-- quote_subscriber keeps each subscriber's last session for the orphan view. quote_fetch_log
-- records every request to a data source and is purged after [retention] fetch_log_days.
-- quote_subscription_tombstone records removals made while the primary database was unreachable:
-- the local SQLite buffer fills it and the replay applies it to the primary, where it stays empty.
-- Codes: market 1 FX, 2 A-shares. Times are UTC unix microseconds in BIGINT columns named *_us.
-- Identifier columns use utf8mb4_bin so that comparisons are case-sensitive, as in SQLite. Every
-- statement is safe to re-run because MySQL commits DDL implicitly.

CREATE TABLE IF NOT EXISTS quote_subscription (
  subscriber  VARCHAR(32)  COLLATE utf8mb4_bin NOT NULL,   -- allowlisted name: order-cna, position, gateway
  market      SMALLINT     NOT NULL,
  symbol      VARCHAR(16)  COLLATE utf8mb4_bin NOT NULL,
  created_us  BIGINT       NOT NULL,
  updated_us  BIGINT       NOT NULL,                       -- last write of the row; the newer row wins on replay
  PRIMARY KEY (subscriber, market, symbol)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS quote_subscriber (
  subscriber    VARCHAR(32) COLLATE utf8mb4_bin NOT NULL PRIMARY KEY,
  instance      BIGINT      NULL,                          -- connected session; NULL while offline
  last_seen_us  BIGINT      NOT NULL,                      -- last time a session was seen
  last_sync_us  BIGINT      NOT NULL,
  updated_us    BIGINT      NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS quote_fetch_log (
  id             BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY,
  market         SMALLINT     NOT NULL,
  symbol         VARCHAR(16)  COLLATE utf8mb4_bin NOT NULL,
  source         VARCHAR(16)  COLLATE utf8mb4_bin NOT NULL,  -- sina, file
  started_us     BIGINT       NOT NULL,
  elapsed_ms     INT          NOT NULL,
  http_status    INT          NOT NULL,                      -- 0 = no HTTP answer
  outcome        VARCHAR(16)  COLLATE utf8mb4_bin NOT NULL,  -- ok, unknown, empty, anomaly, blocked
  bars_returned  INT          NOT NULL,
  bars_new       INT          NOT NULL,
  bars_changed   INT          NOT NULL,
  detail         TEXT         NULL,
  KEY ix_quote_fetch_log_started (started_us)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS quote_subscription_tombstone (
  subscriber  VARCHAR(32)  COLLATE utf8mb4_bin NOT NULL,
  market      SMALLINT     NOT NULL,
  symbol      VARCHAR(16)  COLLATE utf8mb4_bin NOT NULL,
  removed_us  BIGINT       NOT NULL,
  PRIMARY KEY (subscriber, market, symbol)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;
