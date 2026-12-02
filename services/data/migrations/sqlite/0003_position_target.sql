-- Trading targets set by clients through kunlun-position (SQLite).
--
-- Same table, columns, and keys as migrations/mysql/0003_position_target.sql. One row per change
-- of a target: set, clear, expire at the day rollover, and a revise row when a late fill corrects
-- the day totals of an ended target. Rows are immutable (INSERT OR IGNORE on the natural key
-- full_account, market, symbol, rev, revision). rev rises by one with every set, clear, and
-- expire of (full_account, market, symbol) and is never reused; a revise row keeps the rev of the
-- expire row it corrects and numbers itself with revision 1, 2, ... (0 on every other row), so
-- the final totals of an ended target are those of the row with the highest revision of its rev.
-- Money is TEXT holding the exact decimal string kunlun-position sent (read it with
-- CAST(col AS CHAR)); integer columns are INTEGER. Rows are kept for good: retention never
-- deletes them.

CREATE TABLE IF NOT EXISTS position_target_event (
  id           INTEGER PRIMARY KEY AUTOINCREMENT,
  full_account TEXT    NOT NULL,
  fund         TEXT    NOT NULL,
  market       INTEGER NOT NULL,
  symbol       TEXT    NOT NULL,
  ccy          TEXT    NOT NULL,
  rev          INTEGER NOT NULL,                              -- version after the change
  revision     INTEGER NOT NULL DEFAULT 0,                    -- 0, or 1, 2, ... on the revise rows of an expire
  base_rev     INTEGER NOT NULL,                              -- version the change was based on
  trading_day  INTEGER NOT NULL,                              -- YYYYMMDD the target belongs to
  action       TEXT    NOT NULL,                              -- set, clear, expire, revise
  side         INTEGER NULL,                                  -- 1 buy, 2 sell; NULL after clear or expire
  amount       TEXT    NULL,
  prev_side    INTEGER NULL,                                  -- the target the change replaced or ended
  prev_amount  TEXT    NULL,
  source       TEXT    NOT NULL,                              -- client, manager, rollover
  session_id   INTEGER NULL,                                  -- dispatch session of the client
  request_id   INTEGER NULL,
  note         TEXT    NULL,
  day_buy_qty  INTEGER NULL,                                  -- expire, revise: the day's buy and sell totals
  day_buy_amt  TEXT    NULL,
  day_sell_qty INTEGER NULL,
  day_sell_amt TEXT    NULL,
  ts_us        INTEGER NOT NULL,                              -- time kunlun-position applied the change
  CONSTRAINT uk_target_event UNIQUE (full_account, market, symbol, rev, revision)
);
CREATE INDEX IF NOT EXISTS idx_target_event_account_day ON position_target_event (full_account, trading_day);
CREATE INDEX IF NOT EXISTS idx_target_event_fund_day ON position_target_event (fund, trading_day);
