-- Positions and PnL from kunlun-position (SQLite).
--
-- Same tables, columns, and keys as migrations/mysql/0002_position.sql. Money and prices are
-- TEXT holding the exact decimal string kunlun-position sent (a DECIMAL or REAL column would
-- turn them into floating point); read them with CAST(col AS CHAR) on either backend. Integer
-- columns are INTEGER; SQLite compares text with the BINARY collation, which matches the
-- utf8mb4_bin identifier columns on MySQL. Fills, FIFO matches, history samples, and end-of-day
-- lots are immutable (INSERT OR IGNORE on the natural key); position_pnl and position_mark keep
-- the latest value and are only replaced by a newer version (ts_us for marks). position_fifo_match
-- keeps every FIFO revision of a track and day; the current matches are those with rev = fifo_rev
-- of the track's symbol row (level 3) in position_pnl for that trading_day.

CREATE TABLE IF NOT EXISTS position_fill (
  id           INTEGER PRIMARY KEY AUTOINCREMENT,
  exec_id      TEXT    NOT NULL,                              -- FIX Tag 17
  trading_day  INTEGER NOT NULL,                              -- YYYYMMDD of the fill's market
  market       INTEGER NOT NULL,
  fund       TEXT    NOT NULL,
  full_account TEXT    NOT NULL,
  symbol       TEXT    NOT NULL,
  trade_class  INTEGER NOT NULL,
  order_id     INTEGER NOT NULL,
  side         INTEGER NOT NULL,
  qty          INTEGER NOT NULL,
  px           TEXT    NOT NULL,
  amount       TEXT    NOT NULL,                              -- px x qty
  fee          TEXT    NOT NULL,
  tax          TEXT    NOT NULL,
  ch_source    TEXT    NOT NULL,                              -- config or report
  ccy          TEXT    NOT NULL,
  transact_us  INTEGER NOT NULL,
  applied_us   INTEGER NOT NULL,                              -- time position applied the fill
  source       TEXT    NOT NULL,                              -- live, fix_log, seed
  CONSTRAINT uk_fill_exec UNIQUE (exec_id)
);
CREATE INDEX IF NOT EXISTS idx_fill_account_day ON position_fill (full_account, trading_day);
CREATE INDEX IF NOT EXISTS idx_fill_day_market ON position_fill (trading_day, market);
CREATE INDEX IF NOT EXISTS idx_fill_order ON position_fill (order_id);

CREATE TABLE IF NOT EXISTS position_fifo_match (
  id             INTEGER PRIMARY KEY AUTOINCREMENT,
  close_exec_id  TEXT    NOT NULL,
  open_exec_id   TEXT    NOT NULL,
  rev            INTEGER NOT NULL,                            -- FIFO revision; a track and day reads the rev its position_pnl symbol row names in fifo_rev
  trading_day    INTEGER NOT NULL,
  market         INTEGER NOT NULL,
  full_account   TEXT    NOT NULL,
  symbol         TEXT    NOT NULL,
  trade_class    INTEGER NOT NULL,
  close_order_id INTEGER NOT NULL,
  open_order_id  INTEGER NOT NULL,
  open_day       INTEGER NOT NULL,
  qty            INTEGER NOT NULL,
  open_px        TEXT    NOT NULL,
  close_px       TEXT    NOT NULL,
  open_fee       TEXT    NOT NULL,                            -- opening fee released from the lot
  open_tax       TEXT    NOT NULL,
  close_fee      TEXT    NOT NULL,                            -- closing fee assigned to this match
  close_tax      TEXT    NOT NULL,
  cost           TEXT    NOT NULL,                            -- signed cost released, opening charges included
  realized       TEXT    NOT NULL,                            -- net of opening and closing fee and tax
  CONSTRAINT uk_match UNIQUE (close_exec_id, open_exec_id, rev)
);
CREATE INDEX IF NOT EXISTS idx_match_track_day ON position_fifo_match (full_account, symbol, trading_day);
CREATE INDEX IF NOT EXISTS idx_match_day_market ON position_fifo_match (trading_day, market);

CREATE TABLE IF NOT EXISTS position_pnl (
  id           INTEGER PRIMARY KEY AUTOINCREMENT,
  trading_day  INTEGER NOT NULL,                              -- YYYYMMDD of the market
  market       INTEGER NOT NULL,
  level        INTEGER NOT NULL,
  node_key     TEXT    NOT NULL,                              -- T, F|fund, A|account, S|account|symbol|class, C|..., O|order_id
  ccy          TEXT    NOT NULL,
  fund       TEXT    NULL,
  full_account TEXT    NULL,
  symbol       TEXT    NULL,
  trade_class  INTEGER NULL,
  order_id     INTEGER NULL,
  q_open       INTEGER NULL,
  qty          INTEGER NULL,
  cost         TEXT    NULL,                                  -- fee and tax included
  avg_cost     TEXT    NULL,                                  -- fee and tax included
  avg_px       TEXT    NULL,
  mark         TEXT    NULL,
  mark_kind    INTEGER NOT NULL,
  mark_ts_us   INTEGER NULL,
  carry        TEXT    NOT NULL,
  trading      TEXT    NOT NULL,
  day_pnl      TEXT    NOT NULL,                              -- gross
  fee          TEXT    NOT NULL,
  tax          TEXT    NOT NULL,
  day_net      TEXT    NOT NULL,                              -- day_pnl - fee - tax
  realized     TEXT    NOT NULL,                              -- fee and tax included; do not subtract them again
  unrealized   TEXT    NOT NULL,                              -- against the fee- and tax-inclusive cost
  cum_realized TEXT    NOT NULL,
  cum_fee      TEXT    NOT NULL,
  cum_tax      TEXT    NOT NULL,
  accounts     INTEGER NULL,                                  -- fund and total levels: number of accounts
  version      INTEGER NOT NULL,                              -- engine-wide increasing; newer versions replace older ones
  is_final     INTEGER NOT NULL DEFAULT 0,                    -- 1 = final figures of the trading day
  revision     INTEGER NOT NULL DEFAULT 0,                    -- corrections after the end of the day
  fifo_rev     INTEGER NOT NULL DEFAULT 0,                    -- symbol rows: FIFO revision of the track and day; its matches have rev = fifo_rev
  updated_us   INTEGER NOT NULL,                              -- time kunlun-data received the figures
  CONSTRAINT uk_pnl_node UNIQUE (trading_day, market, level, node_key, ccy)
);
CREATE INDEX IF NOT EXISTS idx_pnl_fund_day ON position_pnl (fund, trading_day);
CREATE INDEX IF NOT EXISTS idx_pnl_account_day ON position_pnl (full_account, trading_day);

CREATE TABLE IF NOT EXISTS position_pnl_history (
  id           INTEGER PRIMARY KEY AUTOINCREMENT,
  trading_day  INTEGER NOT NULL,
  market       INTEGER NOT NULL,
  level        INTEGER NOT NULL,
  node_key     TEXT    NOT NULL,
  ccy          TEXT    NOT NULL,
  as_of_us     INTEGER NOT NULL,                              -- sample time; retention deletes by it
  fund       TEXT    NULL,
  full_account TEXT    NULL,
  symbol       TEXT    NULL,
  trade_class  INTEGER NULL,
  order_id     INTEGER NULL,
  q_open       INTEGER NULL,
  qty          INTEGER NULL,
  cost         TEXT    NULL,
  avg_cost     TEXT    NULL,
  avg_px       TEXT    NULL,
  mark         TEXT    NULL,
  mark_kind    INTEGER NOT NULL,
  mark_ts_us   INTEGER NULL,
  carry        TEXT    NOT NULL,
  trading      TEXT    NOT NULL,
  day_pnl      TEXT    NOT NULL,
  fee          TEXT    NOT NULL,
  tax          TEXT    NOT NULL,
  day_net      TEXT    NOT NULL,
  realized     TEXT    NOT NULL,
  unrealized   TEXT    NOT NULL,
  cum_realized TEXT    NOT NULL,
  cum_fee      TEXT    NOT NULL,
  cum_tax      TEXT    NOT NULL,
  accounts     INTEGER NULL,
  version      INTEGER NOT NULL,
  CONSTRAINT uk_pnl_hist UNIQUE (trading_day, market, level, node_key, ccy, as_of_us)
);
CREATE INDEX IF NOT EXISTS idx_pnl_hist_as_of ON position_pnl_history (as_of_us);
CREATE INDEX IF NOT EXISTS idx_pnl_hist_account_day ON position_pnl_history (full_account, trading_day);

CREATE TABLE IF NOT EXISTS position_mark (
  id           INTEGER PRIMARY KEY AUTOINCREMENT,
  trading_day  INTEGER NOT NULL,
  market       INTEGER NOT NULL,
  symbol       TEXT    NOT NULL,
  mark         TEXT    NOT NULL,
  kind         INTEGER NOT NULL,
  ts_us        INTEGER NOT NULL,                              -- time of the source price; newer replaces older
  prev_close   TEXT    NULL,
  close        TEXT    NULL,                                  -- set once the day is closed
  CONSTRAINT uk_mark UNIQUE (trading_day, market, symbol)
);

CREATE TABLE IF NOT EXISTS position_lot_eod (
  id            INTEGER PRIMARY KEY AUTOINCREMENT,
  trading_day   INTEGER NOT NULL,                             -- trading day that ended
  market        INTEGER NOT NULL,
  full_account  TEXT    NOT NULL,
  symbol        TEXT    NOT NULL,
  trade_class   INTEGER NOT NULL,
  open_exec_id  TEXT    NOT NULL,
  revision      INTEGER NOT NULL,
  open_day      INTEGER NOT NULL,
  open_order_id INTEGER NOT NULL,
  qty           INTEGER NOT NULL,                             -- signed remaining quantity
  open_px       TEXT    NOT NULL,
  open_fee      TEXT    NOT NULL,                             -- opening fee not yet released
  open_tax      TEXT    NOT NULL,
  close_mark    TEXT    NULL,
  CONSTRAINT uk_lot_eod UNIQUE (trading_day, market, full_account, symbol, trade_class, open_exec_id, revision)
);
CREATE INDEX IF NOT EXISTS idx_lot_eod_day_market ON position_lot_eod (trading_day, market);
