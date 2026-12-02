-- A-share 5-minute bars of kunlun-quote (MySQL 8.4).
--
-- One row per (symbol, period_s, bar_end_us): the key is the bar's end, as the source labels it.
-- Prices are mantissas with one decimal scale for the row (price = mantissa x 10^-px_scale);
-- volume is in shares. A forming bar is stored with is_final = 0 and replaced by its complete
-- version with a higher rev: rows are written with a conditional upsert that only replaces a row
-- with a newer rev, so a resend, a refetch, or a buffer replay never moves a row backwards.
-- first_seen_us is set when the row is created and never updated. trading_day is YYYYMMDD in
-- Shanghai time. Every statement is safe to re-run because MySQL commits DDL implicitly.

CREATE TABLE IF NOT EXISTS quote_cna_bar (
  symbol         VARCHAR(16)  COLLATE utf8mb4_bin NOT NULL,   -- six digits, without exchange prefix
  period_s       INT          NOT NULL,                       -- 300
  bar_end_us     BIGINT       NOT NULL,
  trading_day    INT          NOT NULL,
  open_m         BIGINT       NOT NULL,
  high_m         BIGINT       NOT NULL,
  low_m          BIGINT       NOT NULL,
  close_m        BIGINT       NOT NULL,
  px_scale       SMALLINT     NOT NULL,
  volume         BIGINT       NOT NULL,
  is_final       SMALLINT     NOT NULL,                       -- 0 forming, 1 complete
  rev            INT          NOT NULL,
  source         VARCHAR(16)  COLLATE utf8mb4_bin NOT NULL,
  first_seen_us  BIGINT       NOT NULL,
  updated_us     BIGINT       NOT NULL,
  PRIMARY KEY (symbol, period_s, bar_end_us),
  KEY ix_quote_cna_bar_day (trading_day, symbol)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;
