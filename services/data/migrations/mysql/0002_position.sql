-- Positions and PnL from kunlun-position (MySQL 8.4).
--
-- Money and prices are DECIMAL(38,10): kunlun-position computes them as fixed-point integers
-- with ten decimal places and sends them as decimal strings, which MySQL converts exactly.
-- Fee and tax are always two separate columns. realized and unrealized already include fee and
-- tax; day_pnl is gross and day_net = day_pnl - fee - tax. Codes: market 1 FX, 2 A-shares;
-- level 0 total, 1 fund, 2 account, 3 symbol, 4 order; trade_class 0 cash, 1 margin buy,
-- 2 short sale; side 1 buy, 2 sell; mark kinds 0 none, 1 last trade, 2 manual, 3 previous
-- close, 4 close, 5 quote, 6 seed. Times are UTC unix microseconds in BIGINT columns named *_us.
-- Identifier columns use utf8mb4_bin so that comparisons are case-sensitive, as in SQLite.
--
-- Fills, FIFO matches, history samples, and end-of-day lots are written with INSERT IGNORE on
-- their natural key (immutable rows). position_pnl and position_mark keep the latest value: an
-- upsert replaces a row only with a newer version (ts_us for marks). Every statement is safe to
-- re-run because MySQL commits DDL implicitly. position_fifo_match keeps every FIFO revision of
-- a track and day; the current matches are those with rev = fifo_rev of the track's symbol row
-- (level 3) in position_pnl for that trading_day.

CREATE TABLE IF NOT EXISTS position_fill (
  id           BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY,
  exec_id      VARCHAR(64)    COLLATE utf8mb4_bin NOT NULL,     -- FIX Tag 17
  trading_day  INT            NOT NULL,                         -- YYYYMMDD of the fill's market
  market       SMALLINT       NOT NULL,
  fund       CHAR(4)        COLLATE utf8mb4_bin NOT NULL,
  full_account CHAR(11)       COLLATE utf8mb4_bin NOT NULL,
  symbol       VARCHAR(16)    COLLATE utf8mb4_bin NOT NULL,
  trade_class  SMALLINT       NOT NULL,
  order_id     BIGINT         NOT NULL,
  side         SMALLINT       NOT NULL,
  qty          BIGINT         NOT NULL,
  px           DECIMAL(38,10) NOT NULL,
  amount       DECIMAL(38,10) NOT NULL,                         -- px x qty
  fee          DECIMAL(38,10) NOT NULL,
  tax          DECIMAL(38,10) NOT NULL,
  ch_source    VARCHAR(8)     COLLATE utf8mb4_bin NOT NULL,     -- config or report
  ccy          CHAR(3)        COLLATE utf8mb4_bin NOT NULL,
  transact_us  BIGINT         NOT NULL,
  applied_us   BIGINT         NOT NULL,                         -- time position applied the fill
  source       VARCHAR(16)    COLLATE utf8mb4_bin NOT NULL,     -- live, fix_log, seed
  UNIQUE KEY uk_fill_exec (exec_id),
  KEY idx_fill_account_day (full_account, trading_day),
  KEY idx_fill_day_market (trading_day, market),
  KEY idx_fill_order (order_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS position_fifo_match (
  id             BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY,
  close_exec_id  VARCHAR(64)    COLLATE utf8mb4_bin NOT NULL,
  open_exec_id   VARCHAR(64)    COLLATE utf8mb4_bin NOT NULL,
  rev            INT            NOT NULL,                       -- FIFO revision; a track and day reads the rev its position_pnl symbol row names in fifo_rev
  trading_day    INT            NOT NULL,
  market         SMALLINT       NOT NULL,
  full_account   CHAR(11)       COLLATE utf8mb4_bin NOT NULL,
  symbol         VARCHAR(16)    COLLATE utf8mb4_bin NOT NULL,
  trade_class    SMALLINT       NOT NULL,
  close_order_id BIGINT         NOT NULL,
  open_order_id  BIGINT         NOT NULL,
  open_day       INT            NOT NULL,
  qty            BIGINT         NOT NULL,
  open_px        DECIMAL(38,10) NOT NULL,
  close_px       DECIMAL(38,10) NOT NULL,
  open_fee       DECIMAL(38,10) NOT NULL,                       -- opening fee released from the lot
  open_tax       DECIMAL(38,10) NOT NULL,
  close_fee      DECIMAL(38,10) NOT NULL,                       -- closing fee assigned to this match
  close_tax      DECIMAL(38,10) NOT NULL,
  cost           DECIMAL(38,10) NOT NULL,                       -- signed cost released, opening charges included
  realized       DECIMAL(38,10) NOT NULL,                       -- net of opening and closing fee and tax
  UNIQUE KEY uk_match (close_exec_id, open_exec_id, rev),
  KEY idx_match_track_day (full_account, symbol, trading_day),
  KEY idx_match_day_market (trading_day, market)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS position_pnl (
  id           BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY,
  trading_day  INT            NOT NULL,                         -- YYYYMMDD of the market
  market       SMALLINT       NOT NULL,
  level        SMALLINT       NOT NULL,
  node_key     VARCHAR(64)    COLLATE utf8mb4_bin NOT NULL,     -- T, F|fund, A|account, S|account|symbol|class, C|..., O|order_id
  ccy          CHAR(3)        COLLATE utf8mb4_bin NOT NULL,
  fund       CHAR(4)        COLLATE utf8mb4_bin NULL,
  full_account CHAR(11)       COLLATE utf8mb4_bin NULL,
  symbol       VARCHAR(16)    COLLATE utf8mb4_bin NULL,
  trade_class  SMALLINT       NULL,
  order_id     BIGINT         NULL,
  q_open       BIGINT         NULL,
  qty          BIGINT         NULL,
  cost         DECIMAL(38,10) NULL,                             -- fee and tax included
  avg_cost     DECIMAL(38,10) NULL,                             -- fee and tax included
  avg_px       DECIMAL(38,10) NULL,
  mark         DECIMAL(38,10) NULL,
  mark_kind    SMALLINT       NOT NULL,
  mark_ts_us   BIGINT         NULL,
  carry        DECIMAL(38,10) NOT NULL,
  trading      DECIMAL(38,10) NOT NULL,
  day_pnl      DECIMAL(38,10) NOT NULL,                         -- gross
  fee          DECIMAL(38,10) NOT NULL,
  tax          DECIMAL(38,10) NOT NULL,
  day_net      DECIMAL(38,10) NOT NULL,                         -- day_pnl - fee - tax
  realized     DECIMAL(38,10) NOT NULL,                         -- fee and tax included; do not subtract them again
  unrealized   DECIMAL(38,10) NOT NULL,                         -- against the fee- and tax-inclusive cost
  cum_realized DECIMAL(38,10) NOT NULL,
  cum_fee      DECIMAL(38,10) NOT NULL,
  cum_tax      DECIMAL(38,10) NOT NULL,
  accounts     INT            NULL,                             -- fund and total levels: number of accounts
  version      BIGINT         NOT NULL,                         -- engine-wide increasing; newer versions replace older ones
  is_final     SMALLINT       NOT NULL DEFAULT 0,               -- 1 = final figures of the trading day
  revision     INT            NOT NULL DEFAULT 0,               -- corrections after the end of the day
  fifo_rev     INT            NOT NULL DEFAULT 0,               -- symbol rows: FIFO revision of the track and day; its matches have rev = fifo_rev
  updated_us   BIGINT         NOT NULL,                         -- time kunlun-data received the figures
  UNIQUE KEY uk_pnl_node (trading_day, market, level, node_key, ccy),
  KEY idx_pnl_fund_day (fund, trading_day),
  KEY idx_pnl_account_day (full_account, trading_day)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS position_pnl_history (
  id           BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY,
  trading_day  INT            NOT NULL,
  market       SMALLINT       NOT NULL,
  level        SMALLINT       NOT NULL,
  node_key     VARCHAR(64)    COLLATE utf8mb4_bin NOT NULL,
  ccy          CHAR(3)        COLLATE utf8mb4_bin NOT NULL,
  as_of_us     BIGINT         NOT NULL,                         -- sample time; retention deletes by it
  fund       CHAR(4)        COLLATE utf8mb4_bin NULL,
  full_account CHAR(11)       COLLATE utf8mb4_bin NULL,
  symbol       VARCHAR(16)    COLLATE utf8mb4_bin NULL,
  trade_class  SMALLINT       NULL,
  order_id     BIGINT         NULL,
  q_open       BIGINT         NULL,
  qty          BIGINT         NULL,
  cost         DECIMAL(38,10) NULL,
  avg_cost     DECIMAL(38,10) NULL,
  avg_px       DECIMAL(38,10) NULL,
  mark         DECIMAL(38,10) NULL,
  mark_kind    SMALLINT       NOT NULL,
  mark_ts_us   BIGINT         NULL,
  carry        DECIMAL(38,10) NOT NULL,
  trading      DECIMAL(38,10) NOT NULL,
  day_pnl      DECIMAL(38,10) NOT NULL,
  fee          DECIMAL(38,10) NOT NULL,
  tax          DECIMAL(38,10) NOT NULL,
  day_net      DECIMAL(38,10) NOT NULL,
  realized     DECIMAL(38,10) NOT NULL,
  unrealized   DECIMAL(38,10) NOT NULL,
  cum_realized DECIMAL(38,10) NOT NULL,
  cum_fee      DECIMAL(38,10) NOT NULL,
  cum_tax      DECIMAL(38,10) NOT NULL,
  accounts     INT            NULL,
  version      BIGINT         NOT NULL,
  UNIQUE KEY uk_pnl_hist (trading_day, market, level, node_key, ccy, as_of_us),
  KEY idx_pnl_hist_as_of (as_of_us),
  KEY idx_pnl_hist_account_day (full_account, trading_day)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS position_mark (
  id           BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY,
  trading_day  INT            NOT NULL,
  market       SMALLINT       NOT NULL,
  symbol       VARCHAR(16)    COLLATE utf8mb4_bin NOT NULL,
  mark         DECIMAL(38,10) NOT NULL,
  kind         SMALLINT       NOT NULL,
  ts_us        BIGINT         NOT NULL,                         -- time of the source price; newer replaces older
  prev_close   DECIMAL(38,10) NULL,
  close        DECIMAL(38,10) NULL,                             -- set once the day is closed
  UNIQUE KEY uk_mark (trading_day, market, symbol)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS position_lot_eod (
  id            BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY,
  trading_day   INT            NOT NULL,                        -- trading day that ended
  market        SMALLINT       NOT NULL,
  full_account  CHAR(11)       COLLATE utf8mb4_bin NOT NULL,
  symbol        VARCHAR(16)    COLLATE utf8mb4_bin NOT NULL,
  trade_class   SMALLINT       NOT NULL,
  open_exec_id  VARCHAR(64)    COLLATE utf8mb4_bin NOT NULL,
  revision      INT            NOT NULL,
  open_day      INT            NOT NULL,
  open_order_id BIGINT         NOT NULL,
  qty           BIGINT         NOT NULL,                        -- signed remaining quantity
  open_px       DECIMAL(38,10) NOT NULL,
  open_fee      DECIMAL(38,10) NOT NULL,                        -- opening fee not yet released
  open_tax      DECIMAL(38,10) NOT NULL,
  close_mark    DECIMAL(38,10) NULL,
  UNIQUE KEY uk_lot_eod (trading_day, market, full_account, symbol, trade_class, open_exec_id, revision),
  KEY idx_lot_eod_day_market (trading_day, market)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;
