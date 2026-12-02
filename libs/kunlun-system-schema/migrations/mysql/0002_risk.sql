-- Risk control of the accounts (kunlun_system, MySQL 8.4): every change of an account's risk
-- settings, and the cash and positions every risk day starts from. Same conventions as
-- 0001_system.sql: times are UTC unix microseconds, JSON values are stored as text, identifier
-- columns use utf8mb4_bin.
--
-- risk_setting_event is append-only: one row per changed limit (target `limit:{ccy}`) or
-- symbol (target `level:{market}:{symbol}`) of one write, never changed afterwards. Its
-- `event_id` is the store sequence number kunlun-system gives the row. Rows kunlun-system writes
-- itself (an intraday funding adjustment, the day's baseline) have no acting user and the role
-- `system`.
--
-- risk_baseline holds one row per risk day and account: the position service's cash and
-- positions as read when the day started (the markets read later in the day added with their
-- own read time). It is an upsert table without a unique key besides the primary key.

CREATE TABLE IF NOT EXISTS risk_setting_event (
  event_id             BIGINT       NOT NULL,                          -- store sequence number
  day                  CHAR(10)     COLLATE utf8mb4_bin NOT NULL,      -- risk day YYYY-MM-DD
  full_account         CHAR(11)     COLLATE utf8mb4_bin NOT NULL,
  fund_code            CHAR(4)      COLLATE utf8mb4_bin NOT NULL,
  version              BIGINT       NOT NULL,                          -- the account's settings version after the change
  op                   VARCHAR(64)  COLLATE utf8mb4_bin NOT NULL,      -- risk.set_limit, risk.set_levels, risk.reset, system.funding_adj, system.baseline
  target_kind          VARCHAR(8)   COLLATE utf8mb4_bin NOT NULL,      -- limit, level
  ccy                  CHAR(3)      COLLATE utf8mb4_bin NULL,          -- a limit
  market               VARCHAR(8)   COLLATE utf8mb4_bin NULL,          -- a level
  symbol               VARCHAR(16)  COLLATE utf8mb4_bin NULL,          -- a level
  target_key           VARCHAR(64)  COLLATE utf8mb4_bin NOT NULL,      -- limit:CNY, level:cna:600519
  before_json          MEDIUMTEXT   NULL,                              -- JSON: as given, as a number, source
  after_json           MEDIUMTEXT   NOT NULL,                          -- JSON
  base_json            MEDIUMTEXT   NULL,                              -- JSON: the baseline then; NULL while pending
  reason               VARCHAR(256) COLLATE utf8mb4_bin NULL,
  actor_user_id        BIGINT       NULL,                              -- NULL for kunlun-system
  actor_role           VARCHAR(16)  COLLATE utf8mb4_bin NOT NULL,      -- admin, manager, system
  peer_ip              VARCHAR(45)  COLLATE utf8mb4_bin NULL,
  request_id           VARCHAR(64)  COLLATE utf8mb4_bin NOT NULL,
  created_us           BIGINT       NOT NULL,
  PRIMARY KEY (event_id),
  UNIQUE KEY uk_risk_event_target (full_account, version, target_key),
  KEY idx_risk_event_account (full_account, created_us),
  KEY idx_risk_event_fund (fund_code, event_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS risk_baseline (
  day                  CHAR(10)     COLLATE utf8mb4_bin NOT NULL,      -- risk day YYYY-MM-DD
  full_account         CHAR(11)     COLLATE utf8mb4_bin NOT NULL,
  fund_code            CHAR(4)      COLLATE utf8mb4_bin NOT NULL,
  cash_json            MEDIUMTEXT   NOT NULL,                          -- JSON [{"ccy","cash","margin"}]
  positions_json       MEDIUMTEXT   NOT NULL,                          -- JSON [{"market","symbol","qty","q_open","synced_us"}]
  markets              VARCHAR(255) COLLATE utf8mb4_bin NOT NULL,      -- JSON: the markets whose positions the row holds
  modes                VARCHAR(255) COLLATE utf8mb4_bin NULL,          -- JSON: the account service's mode of each market
  reply_seq_hwm        BIGINT       NULL,                              -- the position service's report sequence mark
  generation           BIGINT       NOT NULL,                          -- the publication that started the day
  funding_generation   BIGINT       NOT NULL,                          -- the funding generation the position service had acknowledged
  synced_us            BIGINT       NOT NULL,
  PRIMARY KEY (day, full_account)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;
