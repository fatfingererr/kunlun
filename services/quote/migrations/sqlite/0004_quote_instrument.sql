-- Daily instrument master of kunlun-quote (SQLite).
--
-- Same tables, columns, and keys as migrations/mysql/0004_quote_instrument.sql: one header row
-- per (market, trading_day) with the state of the day, and the rows of the ready days' newest
-- revision keyed by (trading_day, symbol), prices as mantissas with the row's px_scale.

CREATE TABLE IF NOT EXISTS quote_instrument_day (
  market               INTEGER NOT NULL,
  trading_day          INTEGER NOT NULL,
  status               INTEGER NOT NULL,   -- 1 pending, 2 ready, 3 failed, 4 non_trading
  rev                  INTEGER NOT NULL,   -- 0 while no rows
  phase                INTEGER NOT NULL,   -- 0 none, 1 preopen, 2 confirmed, 3 manual
  row_count            INTEGER NOT NULL,
  board_counts         TEXT    NOT NULL,   -- JSON {"sse_main":1700,...}
  digest               TEXT    NULL,
  source               TEXT    NULL,
  limit_computed       INTEGER NOT NULL,
  mismatch_count       INTEGER NOT NULL,
  name_outside_gb2312  INTEGER NOT NULL,
  attempts             INTEGER NOT NULL,
  last_error           TEXT    NULL,
  started_us           INTEGER NULL,
  published_us         INTEGER NULL,
  updated_us           INTEGER NOT NULL,
  PRIMARY KEY (market, trading_day)
);

CREATE TABLE IF NOT EXISTS quote_cna_instrument (
  trading_day     INTEGER NOT NULL,
  symbol          TEXT    NOT NULL,   -- six digits, without exchange prefix
  rev             INTEGER NOT NULL,
  exchange        INTEGER NOT NULL,
  board           INTEGER NOT NULL,
  name            TEXT    NOT NULL,
  status          INTEGER NOT NULL,
  flags           INTEGER NOT NULL,
  px_scale        INTEGER NOT NULL,
  prev_close_m    INTEGER NULL,
  limit_up_m      INTEGER NULL,
  limit_down_m    INTEGER NULL,
  limit_source    INTEGER NOT NULL,
  limit_pct       INTEGER NULL,
  min_qty         INTEGER NOT NULL,
  qty_step        INTEGER NOT NULL,
  list_date       INTEGER NULL,
  total_shares    INTEGER NULL,
  float_shares    INTEGER NULL,
  industry        TEXT    NULL,
  source          TEXT    NOT NULL,
  updated_us      INTEGER NOT NULL,
  PRIMARY KEY (trading_day, symbol)
);
