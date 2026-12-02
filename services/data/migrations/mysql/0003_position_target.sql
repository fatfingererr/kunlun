-- Trading targets set by clients through kunlun-position (MySQL 8.4).
--
-- One row per change of a target: set, clear, expire at the day rollover, and a revise row when a
-- late fill corrects the day totals of an ended target. Rows are immutable and written with
-- INSERT IGNORE on the natural key (full_account, market, symbol, rev, revision). rev rises by one
-- with every set, clear, and expire of (full_account, market, symbol) and is never reused; a
-- revise row keeps the rev of the expire row it corrects and numbers itself with revision 1, 2, ...
-- (0 on every other row), so the final totals of an ended target are those of the row with the
-- highest revision of its rev. Codes: market 1 FX, 2 A-shares; side and prev_side 1 buy, 2 sell;
-- action set, clear, expire, revise; source client, manager, rollover. Money is DECIMAL(38,10)
-- (kunlun-position sends exact decimal strings); times are UTC unix microseconds in BIGINT columns
-- named *_us. Identifier columns use utf8mb4_bin so that comparisons are case-sensitive, as in
-- SQLite. A note holds at most 64 bytes, so it always fits VARCHAR(64). Rows are kept for good:
-- retention never deletes them. Every statement is safe to re-run because MySQL commits DDL
-- implicitly.

CREATE TABLE IF NOT EXISTS position_target_event (
  id           BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY,
  full_account CHAR(11)        COLLATE utf8mb4_bin NOT NULL,
  fund         CHAR(4)         COLLATE utf8mb4_bin NOT NULL,
  market       SMALLINT        NOT NULL,
  symbol       VARCHAR(16)     COLLATE utf8mb4_bin NOT NULL,
  ccy          CHAR(3)         COLLATE utf8mb4_bin NOT NULL,
  rev          INT UNSIGNED    NOT NULL,                        -- version after the change
  revision     INT UNSIGNED    NOT NULL DEFAULT 0,              -- 0, or 1, 2, ... on the revise rows of an expire
  base_rev     INT UNSIGNED    NOT NULL,                        -- version the change was based on
  trading_day  INT             NOT NULL,                        -- YYYYMMDD the target belongs to
  action       VARCHAR(8)      COLLATE utf8mb4_bin NOT NULL,    -- set, clear, expire, revise
  side         SMALLINT        NULL,                            -- NULL after clear or expire
  amount       DECIMAL(38,10)  NULL,
  prev_side    SMALLINT        NULL,                            -- the target the change replaced or ended
  prev_amount  DECIMAL(38,10)  NULL,
  source       VARCHAR(8)      COLLATE utf8mb4_bin NOT NULL,    -- client, manager, rollover
  session_id   BIGINT UNSIGNED NULL,                            -- dispatch session of the client
  request_id   INT UNSIGNED    NULL,
  note         VARCHAR(64)     COLLATE utf8mb4_bin NULL,
  day_buy_qty  BIGINT          NULL,                            -- expire, revise: the day's buy and sell totals
  day_buy_amt  DECIMAL(38,10)  NULL,
  day_sell_qty BIGINT          NULL,
  day_sell_amt DECIMAL(38,10)  NULL,
  ts_us        BIGINT          NOT NULL,                        -- time kunlun-position applied the change
  UNIQUE KEY uk_target_event (full_account, market, symbol, rev, revision),
  KEY idx_target_event_account_day (full_account, trading_day),
  KEY idx_target_event_fund_day (fund, trading_day)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;
