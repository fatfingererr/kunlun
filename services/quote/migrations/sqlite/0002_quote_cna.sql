-- A-share 5-minute bars of kunlun-quote (SQLite).
--
-- Same table, columns, and keys as migrations/mysql/0002_quote_cna.sql: one row per
-- (symbol, period_s, bar_end_us), prices as mantissas with the row's px_scale, volume in shares,
-- rows replaced only by a higher rev, first_seen_us never updated.

CREATE TABLE IF NOT EXISTS quote_cna_bar (
  symbol         TEXT    NOT NULL,   -- six digits, without exchange prefix
  period_s       INTEGER NOT NULL,   -- 300
  bar_end_us     INTEGER NOT NULL,
  trading_day    INTEGER NOT NULL,
  open_m         INTEGER NOT NULL,
  high_m         INTEGER NOT NULL,
  low_m          INTEGER NOT NULL,
  close_m        INTEGER NOT NULL,
  px_scale       INTEGER NOT NULL,
  volume         INTEGER NOT NULL,
  is_final       INTEGER NOT NULL,   -- 0 forming, 1 complete
  rev            INTEGER NOT NULL,
  source         TEXT    NOT NULL,
  first_seen_us  INTEGER NOT NULL,
  updated_us     INTEGER NOT NULL,
  PRIMARY KEY (symbol, period_s, bar_end_us)
);
CREATE INDEX IF NOT EXISTS ix_quote_cna_bar_day ON quote_cna_bar (trading_day, symbol);
