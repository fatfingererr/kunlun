-- Daily instrument master of kunlun-quote (MySQL 8.4).
--
-- quote_instrument_day: one row per (market, trading_day), written at the market's day start
-- (pending or non_trading) and updated by every fetch attempt and publication. Only a day with
-- status = 2 (ready) has rows; rev names the rows' version. A publication replaces the day's rows
-- and its header row in one transaction, so a reader that reads the header first and then pages
-- the rows with WHERE rev = ? never sees a mixture. The rows of the newest keep_days ready days
-- are kept; older rows and headers are deleted after a publication. trading_day is YYYYMMDD in
-- Shanghai time. Codes: market 2 A-shares; status 1 pending, 2 ready, 3 failed, 4 non_trading;
-- phase 0 none, 1 preopen, 2 confirmed, 3 manual. Times are UTC unix microseconds. Every
-- statement is safe to re-run because MySQL commits DDL implicitly.

CREATE TABLE IF NOT EXISTS quote_instrument_day (
  market               SMALLINT     NOT NULL,
  trading_day          INT          NOT NULL,
  status               SMALLINT     NOT NULL,
  rev                  INT          NOT NULL,                       -- 0 while no rows
  phase                SMALLINT     NOT NULL,
  row_count            INT          NOT NULL,
  board_counts         VARCHAR(255) COLLATE utf8mb4_bin NOT NULL,   -- JSON {"sse_main":1700,...}
  digest               CHAR(71)     COLLATE utf8mb4_bin NULL,       -- sha256:<64 hex> of the canonical rows
  source               VARCHAR(16)  COLLATE utf8mb4_bin NULL,       -- eastmoney, sina, file
  limit_computed       INT          NOT NULL,                       -- rows whose limits kunlun computed
  mismatch_count       INT          NOT NULL,                       -- differences found by the last confirmation
  name_outside_gb2312  INT          NOT NULL,                       -- rows whose name has a character outside GB2312
  attempts             INT          NOT NULL,
  last_error           VARCHAR(255) NULL,
  started_us           BIGINT       NULL,
  published_us         BIGINT       NULL,
  updated_us           BIGINT       NOT NULL,
  PRIMARY KEY (market, trading_day)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

-- quote_cna_instrument: the A-share rows of the ready days, one row per (trading_day, symbol) of
-- the day's newest revision. Prices are mantissas with px_scale (price = mantissa x
-- 10^-px_scale); NULL limits mean no price limit that day. Codes: exchange 1 SSE, 2 SZSE, 3 BSE;
-- board 1 sse_main, 2 star, 3 szse_main, 4 chinext, 5 bse; status 1 normal, 2 suspended,
-- 3 pending (not listed yet); limit_source 1 computed, 2 source. flags bits: 0 risk_warning (ST),
-- 1 delisting_risk (*ST), 2 delisting_period, 3 new_listing (N or C), 4 ex_dividend, 5 ex_rights,
-- 6 unprofitable (-U), 7 weighted_voting (-W), 8 no_limit.
CREATE TABLE IF NOT EXISTS quote_cna_instrument (
  trading_day     INT          NOT NULL,
  symbol          VARCHAR(16)  COLLATE utf8mb4_bin NOT NULL,   -- six digits, without exchange prefix
  rev             INT          NOT NULL,
  exchange        SMALLINT     NOT NULL,
  board           SMALLINT     NOT NULL,
  name            VARCHAR(32)  NOT NULL,                       -- exchange short name as the source gives it
  status          SMALLINT     NOT NULL,
  flags           INT          NOT NULL,
  px_scale        SMALLINT     NOT NULL,
  prev_close_m    BIGINT       NULL,                           -- the day's base price (ex-rights reference price on ex-dates)
  limit_up_m      BIGINT       NULL,
  limit_down_m    BIGINT       NULL,
  limit_source    SMALLINT     NOT NULL,
  limit_pct       SMALLINT     NULL,
  min_qty         INT          NOT NULL,                       -- shares: 100 (200 on STAR)
  qty_step        INT          NOT NULL,                       -- shares: 100 (1 on STAR and BSE)
  list_date       INT          NULL,                           -- YYYYMMDD
  total_shares    BIGINT       NULL,
  float_shares    BIGINT       NULL,
  industry        VARCHAR(32)  NULL,
  source          VARCHAR(16)  COLLATE utf8mb4_bin NOT NULL,
  updated_us      BIGINT       NOT NULL,
  PRIMARY KEY (trading_day, symbol)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;
