-- The system domain (kunlun_system, MySQL 8.4): users, funds, accounts, manager sessions,
-- directory publications, the audit trail, the fund bank ledger and its projections, and the
-- tables the system store of kunlun-data keeps for itself.
--
-- kunlun-system never connects to this database. It sends every change as one write set over
-- K28; the system store of kunlun-data commits it in one transaction (here, or in its SQLite
-- buffer with the same schema while this server is unreachable, replayed later in sequence
-- order). The table catalog of kunlun-system-schema describes every table below and is checked
-- against this file by the crate's tests.
--
-- Conventions: times are UTC unix microseconds in BIGINT columns named *_us; JSON values are
-- stored as text; money, prices, fees and taxes are DECIMAL(38,10), bound as decimal strings and
-- read back with CAST(col AS CHAR); booleans are SMALLINT 0/1. Identifier columns use
-- utf8mb4_bin so that comparisons are case-sensitive, as in SQLite. Upsert tables have no unique
-- key besides the primary key, because ON DUPLICATE KEY UPDATE matches any unique key; the
-- append-only tables carry their sequence numbers as unique keys. `before`, `after` and `view`
-- are quoted because MySQL reserves them. Every statement is safe to re-run because MySQL
-- commits DDL implicitly.

CREATE TABLE IF NOT EXISTS sys_user (
  id                   BIGINT       NOT NULL,
  username             VARCHAR(32)  COLLATE utf8mb4_bin NOT NULL,
  display_name         VARCHAR(64)  COLLATE utf8mb4_bin NOT NULL,
  role                 VARCHAR(16)  COLLATE utf8mb4_bin NOT NULL,      -- admin, manager
  status               VARCHAR(16)  COLLATE utf8mb4_bin NOT NULL,      -- active, disabled
  password_hash        VARCHAR(255) COLLATE utf8mb4_bin NOT NULL,      -- argon2id PHC string
  must_change_password SMALLINT     NOT NULL,
  failed_logins        BIGINT       NOT NULL,
  locked_until_us      BIGINT       NULL,
  created_us           BIGINT       NOT NULL,
  created_by           BIGINT       NULL,
  updated_us           BIGINT       NOT NULL,
  last_login_us        BIGINT       NULL,
  version              BIGINT       NOT NULL,
  PRIMARY KEY (id),
  KEY idx_user_username (username)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS sys_user_fund (
  user_id              BIGINT       NOT NULL,
  fund_code          CHAR(4)      COLLATE utf8mb4_bin NOT NULL,
  granted_us           BIGINT       NOT NULL,
  granted_by           BIGINT       NULL,
  PRIMARY KEY (user_id, fund_code),
  KEY idx_user_fund_fund (fund_code)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS sys_fund (
  code                 CHAR(4)      COLLATE utf8mb4_bin NOT NULL,
  name                 VARCHAR(64)  COLLATE utf8mb4_bin NOT NULL,
  status               VARCHAR(16)  COLLATE utf8mb4_bin NOT NULL,      -- active, closed
  next_account_seq     BIGINT       NOT NULL,                          -- seven-digit number of the next account
  risk_defaults        TEXT         NULL,                              -- JSON
  created_us           BIGINT       NOT NULL,
  created_by           BIGINT       NULL,
  updated_us           BIGINT       NOT NULL,
  version              BIGINT       NOT NULL,
  PRIMARY KEY (code)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS sys_account (
  full_account         CHAR(11)     COLLATE utf8mb4_bin NOT NULL,
  fund_code          CHAR(4)      COLLATE utf8mb4_bin NOT NULL,
  seq                  BIGINT       NOT NULL,                          -- the seven-digit number
  name                 VARCHAR(64)  COLLATE utf8mb4_bin NOT NULL,
  status               VARCHAR(16)  COLLATE utf8mb4_bin NOT NULL,      -- active, suspended, closed
  markets              TEXT         NOT NULL,                          -- JSON array of market names
  password_hash        VARCHAR(255) COLLATE utf8mb4_bin NULL,
  must_change_password SMALLINT     NOT NULL,
  dma                  TEXT         NULL,                              -- JSON
  risk                 TEXT         NULL,                              -- JSON
  created_us           BIGINT       NOT NULL,
  created_by           BIGINT       NULL,
  updated_us           BIGINT       NOT NULL,
  closed_us            BIGINT       NULL,
  version              BIGINT       NOT NULL,
  PRIMARY KEY (full_account),
  KEY idx_account_fund (fund_code, seq)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS manager_session (
  token_hash           VARCHAR(64)  COLLATE utf8mb4_bin NOT NULL,
  user_id              BIGINT       NOT NULL,
  created_us           BIGINT       NOT NULL,
  expires_us           BIGINT       NOT NULL,
  last_seen_us         BIGINT       NOT NULL,
  peer_ip              VARCHAR(45)  COLLATE utf8mb4_bin NULL,
  revoked              SMALLINT     NOT NULL,
  PRIMARY KEY (token_hash),
  KEY idx_session_user (user_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS directory_publication (
  generation           BIGINT       NOT NULL,
  published_us         BIGINT       NOT NULL,
  reason               VARCHAR(16)  COLLATE utf8mb4_bin NOT NULL,      -- scheduled, catch_up, manual, security, emergency
  actor_user_id        BIGINT       NULL,
  ledger_hwm           BIGINT       NOT NULL,
  account_count        BIGINT       NOT NULL,
  base_generation      BIGINT       NULL,                              -- the publication an emergency one was built on
  effective_days       TEXT         NULL,                              -- JSON: market to YYYYMMDD
  digest_auth          VARCHAR(80)  COLLATE utf8mb4_bin NOT NULL,
  digest_trading       VARCHAR(80)  COLLATE utf8mb4_bin NOT NULL,
  digest_funding       VARCHAR(80)  COLLATE utf8mb4_bin NOT NULL,
  payload_auth         LONGTEXT     NULL,                              -- JSON of the pushed view
  payload_trading      LONGTEXT     NULL,
  payload_funding      LONGTEXT     NULL,
  PRIMARY KEY (generation)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS directory_ack (
  ack_uid              CHAR(26)     COLLATE utf8mb4_bin NOT NULL,
  generation           BIGINT       NOT NULL,
  consumer             VARCHAR(32)  COLLATE utf8mb4_bin NOT NULL,
  `view`               VARCHAR(16)  COLLATE utf8mb4_bin NOT NULL,      -- auth, trading, funding
  status               VARCHAR(16)  COLLATE utf8mb4_bin NOT NULL,      -- applied, rejected, stale
  digest               VARCHAR(80)  COLLATE utf8mb4_bin NOT NULL,
  detail               VARCHAR(512) COLLATE utf8mb4_bin NULL,
  ts_us                BIGINT       NOT NULL,
  PRIMARY KEY (ack_uid),
  KEY idx_ack_generation (generation)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS audit_log (
  audit_uid            CHAR(26)     COLLATE utf8mb4_bin NOT NULL,
  audit_seq            BIGINT       NOT NULL,
  ts_us                BIGINT       NOT NULL,
  fund_code          CHAR(4)      COLLATE utf8mb4_bin NULL,          -- the fund the operation concerns
  actor_user_id        BIGINT       NULL,
  actor_role           VARCHAR(16)  COLLATE utf8mb4_bin NULL,
  peer_ip              VARCHAR(45)  COLLATE utf8mb4_bin NULL,
  op                   VARCHAR(64)  COLLATE utf8mb4_bin NOT NULL,
  target               VARCHAR(64)  COLLATE utf8mb4_bin NOT NULL,
  request_id           VARCHAR(36)  COLLATE utf8mb4_bin NULL,
  `before`             MEDIUMTEXT   NULL,                              -- JSON
  `after`              MEDIUMTEXT   NULL,                              -- JSON
  result               VARCHAR(64)  COLLATE utf8mb4_bin NOT NULL,
  detail               MEDIUMTEXT   NULL,                              -- JSON
  PRIMARY KEY (audit_uid),
  UNIQUE KEY uk_audit_seq (audit_seq),
  KEY idx_audit_fund_seq (fund_code, audit_seq),
  KEY idx_audit_ts (ts_us)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS ledger_txn (
  txn_uid              CHAR(26)     COLLATE utf8mb4_bin NOT NULL,
  txn_seq              BIGINT       NOT NULL,
  kind                 VARCHAR(16)  COLLATE utf8mb4_bin NOT NULL,      -- fund, defund, allocate, recall, reverse
  zeroing              SMALLINT     NOT NULL,
  fund_code          CHAR(4)      COLLATE utf8mb4_bin NOT NULL,
  from_holder          VARCHAR(24)  COLLATE utf8mb4_bin NOT NULL,      -- EXT, B:{fund}, A:{full_account}
  to_holder            VARCHAR(24)  COLLATE utf8mb4_bin NOT NULL,
  asset_kind           VARCHAR(8)   COLLATE utf8mb4_bin NOT NULL,      -- cash, stock
  ccy                  CHAR(3)      COLLATE utf8mb4_bin NULL,
  market               VARCHAR(8)   COLLATE utf8mb4_bin NULL,
  symbol               VARCHAR(16)  COLLATE utf8mb4_bin NULL,
  req_amount_minor     BIGINT       NULL,
  req_qty              BIGINT       NULL,
  cost_px              DECIMAL(38,10) NULL,
  cost_fee             DECIMAL(38,10) NULL,
  cost_tax             DECIMAL(38,10) NULL,
  partial_policy       VARCHAR(8)   COLLATE utf8mb4_bin NULL,
  actor_user_id        BIGINT       NOT NULL,
  actor_username       VARCHAR(32)  COLLATE utf8mb4_bin NOT NULL,
  actor_role           VARCHAR(16)  COLLATE utf8mb4_bin NOT NULL,
  request_id           VARCHAR(36)  COLLATE utf8mb4_bin NOT NULL,
  reason               VARCHAR(256) COLLATE utf8mb4_bin NOT NULL,
  peer_ip              VARCHAR(45)  COLLATE utf8mb4_bin NULL,
  session_id           BIGINT       NULL,
  client_version       VARCHAR(32)  COLLATE utf8mb4_bin NULL,
  reverses_txn_uid     CHAR(26)     COLLATE utf8mb4_bin NULL,
  write_set_uid        CHAR(26)     COLLATE utf8mb4_bin NOT NULL,
  created_us           BIGINT       NOT NULL,
  PRIMARY KEY (txn_uid),
  UNIQUE KEY uk_txn_seq (txn_seq),
  UNIQUE KEY uk_txn_request (actor_user_id, request_id),
  KEY idx_txn_fund_seq (fund_code, txn_seq)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS ledger_event (
  event_uid            CHAR(26)     COLLATE utf8mb4_bin NOT NULL,
  event_seq            BIGINT       NOT NULL,
  txn_uid              CHAR(26)     COLLATE utf8mb4_bin NOT NULL,
  state_from           VARCHAR(16)  COLLATE utf8mb4_bin NOT NULL,
  state_to             VARCHAR(16)  COLLATE utf8mb4_bin NOT NULL,
  event_kind           VARCHAR(24)  COLLATE utf8mb4_bin NOT NULL,
  generation           BIGINT       NULL,
  applied_amount_minor BIGINT       NULL,
  applied_qty          BIGINT       NULL,
  cut_amount_minor     BIGINT       NULL,
  cut_qty              BIGINT       NULL,
  reason_code          VARCHAR(64)  COLLATE utf8mb4_bin NULL,
  reason_text          VARCHAR(256) COLLATE utf8mb4_bin NULL,
  source               VARCHAR(16)  COLLATE utf8mb4_bin NOT NULL,      -- manager_app, scheduler, position, system
  actor_user_id        BIGINT       NULL,
  actor_role           VARCHAR(16)  COLLATE utf8mb4_bin NULL,
  consumer_ref         VARCHAR(64)  COLLATE utf8mb4_bin NULL,
  write_set_uid        CHAR(26)     COLLATE utf8mb4_bin NOT NULL,
  ts_us                BIGINT       NOT NULL,
  PRIMARY KEY (event_uid),
  UNIQUE KEY uk_event_seq (event_seq),
  KEY idx_event_txn (txn_uid, event_seq),
  KEY idx_event_ts (ts_us)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS ledger_posting (
  posting_uid          CHAR(26)     COLLATE utf8mb4_bin NOT NULL,
  posting_seq          BIGINT       NOT NULL,
  event_uid            CHAR(26)     COLLATE utf8mb4_bin NOT NULL,
  txn_uid              CHAR(26)     COLLATE utf8mb4_bin NOT NULL,
  holder               VARCHAR(24)  COLLATE utf8mb4_bin NOT NULL,
  bucket               VARCHAR(16)  COLLATE utf8mb4_bin NOT NULL,      -- ext, free, reserved, net_funded
  fund_code          CHAR(4)      COLLATE utf8mb4_bin NOT NULL,
  asset_kind           VARCHAR(8)   COLLATE utf8mb4_bin NOT NULL,
  ccy                  CHAR(3)      COLLATE utf8mb4_bin NULL,
  market               VARCHAR(8)   COLLATE utf8mb4_bin NULL,
  symbol               VARCHAR(16)  COLLATE utf8mb4_bin NULL,
  delta_minor          BIGINT       NULL,                              -- cash
  delta_qty            BIGINT       NULL,                              -- shares
  ts_us                BIGINT       NOT NULL,
  PRIMARY KEY (posting_uid),
  UNIQUE KEY uk_posting_seq (posting_seq),
  KEY idx_posting_event (event_uid),
  KEY idx_posting_txn (txn_uid),
  KEY idx_posting_holder (holder, bucket)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS ledger_lot (
  lot_move_uid         CHAR(26)     COLLATE utf8mb4_bin NOT NULL,
  lot_seq              BIGINT       NOT NULL,
  posting_uid          CHAR(26)     COLLATE utf8mb4_bin NOT NULL,
  batch_id             VARCHAR(48)  COLLATE utf8mb4_bin NOT NULL,      -- B-{txn_seq}, ACQ-{txn_seq}-{n}
  qty                  BIGINT       NOT NULL,                          -- signed shares
  px                   DECIMAL(38,10) NOT NULL,
  fee                  DECIMAL(38,10) NOT NULL,
  tax                  DECIMAL(38,10) NOT NULL,
  origin_day           BIGINT       NOT NULL,                          -- YYYYMMDD
  ts_us                BIGINT       NOT NULL,
  PRIMARY KEY (lot_move_uid),
  UNIQUE KEY uk_lot_seq (lot_seq),
  KEY idx_lot_posting (posting_uid),
  KEY idx_lot_batch (batch_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS bank_cash (
  fund_code          CHAR(4)      COLLATE utf8mb4_bin NOT NULL,
  ccy                  CHAR(3)      COLLATE utf8mb4_bin NOT NULL,
  free_minor           BIGINT       NOT NULL,
  reserved_minor       BIGINT       NOT NULL,
  recalling_minor      BIGINT       NOT NULL,
  updated_us           BIGINT       NOT NULL,
  PRIMARY KEY (fund_code, ccy)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS bank_lot (
  fund_code          CHAR(4)      COLLATE utf8mb4_bin NOT NULL,
  batch_id             VARCHAR(48)  COLLATE utf8mb4_bin NOT NULL,
  market               VARCHAR(8)   COLLATE utf8mb4_bin NOT NULL,
  symbol               VARCHAR(16)  COLLATE utf8mb4_bin NOT NULL,
  free_qty             BIGINT       NOT NULL,
  reserved_qty         BIGINT       NOT NULL,
  px                   DECIMAL(38,10) NOT NULL,
  fee                  DECIMAL(38,10) NOT NULL,
  tax                  DECIMAL(38,10) NOT NULL,
  origin_day           BIGINT       NOT NULL,
  updated_us           BIGINT       NOT NULL,
  PRIMARY KEY (fund_code, batch_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS account_funding (
  full_account         CHAR(11)     COLLATE utf8mb4_bin NOT NULL,
  asset_key            VARCHAR(40)  COLLATE utf8mb4_bin NOT NULL,      -- cash:{ccy}, stock:{market}:{symbol}
  fund_code          CHAR(4)      COLLATE utf8mb4_bin NOT NULL,
  asset_kind           VARCHAR(8)   COLLATE utf8mb4_bin NOT NULL,
  ccy                  CHAR(3)      COLLATE utf8mb4_bin NULL,
  market               VARCHAR(8)   COLLATE utf8mb4_bin NULL,
  symbol               VARCHAR(16)  COLLATE utf8mb4_bin NULL,
  net_amount_minor     BIGINT       NULL,
  net_qty              BIGINT       NULL,
  updated_us           BIGINT       NOT NULL,
  PRIMARY KEY (full_account, asset_key),
  KEY idx_funding_fund (fund_code)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS ledger_txn_state (
  txn_uid              CHAR(26)     COLLATE utf8mb4_bin NOT NULL,
  state                VARCHAR(16)  COLLATE utf8mb4_bin NOT NULL,
  applied_amount_minor BIGINT       NULL,
  applied_qty          BIGINT       NULL,
  cut_amount_minor     BIGINT       NULL,
  cut_qty              BIGINT       NULL,
  generation           BIGINT       NULL,
  last_event_seq       BIGINT       NOT NULL,
  updated_us           BIGINT       NOT NULL,
  PRIMARY KEY (txn_uid),
  KEY idx_txn_state_state (state)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

-- Kept by the system store itself; no write set names them.

-- One row (id 1): the writer epoch raised by every K28 open, and the newest committed write set.
CREATE TABLE IF NOT EXISTS system_store_head (
  id                   BIGINT       NOT NULL,
  writer_epoch         BIGINT       NOT NULL,
  head_seq             BIGINT       NOT NULL,
  last_write_set_uid   CHAR(26)     COLLATE utf8mb4_bin NULL,
  updated_us           BIGINT       NOT NULL,
  PRIMARY KEY (id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

-- Every committed write set: duplicate detection by uid and the sequence check.
CREATE TABLE IF NOT EXISTS system_write_set (
  write_set_uid        CHAR(26)     COLLATE utf8mb4_bin NOT NULL,
  epoch                BIGINT       NOT NULL,
  seq_from             BIGINT       NOT NULL,
  seq_to               BIGINT       NOT NULL,
  row_count            BIGINT       NOT NULL,
  digest               VARCHAR(80)  COLLATE utf8mb4_bin NOT NULL,      -- sha256 of the canonical write set
  committed_us         BIGINT       NOT NULL,
  PRIMARY KEY (write_set_uid),
  UNIQUE KEY uk_write_set_from (seq_from),
  KEY idx_write_set_to (seq_to)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

-- The write sets committed to the SQLite buffer, whole, in sequence order, for the replay; empty
-- in the NAS database.
CREATE TABLE IF NOT EXISTS system_buffer_log (
  write_set_uid        CHAR(26)     COLLATE utf8mb4_bin NOT NULL,
  seq_from             BIGINT       NOT NULL,
  seq_to               BIGINT       NOT NULL,
  epoch                BIGINT       NOT NULL,
  row_count            BIGINT       NOT NULL,
  body                 LONGTEXT     NOT NULL,                          -- JSON of the write set
  buffered_us          BIGINT       NOT NULL,
  replayed_us          BIGINT       NULL,
  PRIMARY KEY (write_set_uid),
  UNIQUE KEY uk_buffer_log_from (seq_from)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

-- Keys deleted while buffering, so that reads merging the NAS and the buffer leave them out;
-- empty in the NAS database.
CREATE TABLE IF NOT EXISTS system_buffer_tombstone (
  tbl                  VARCHAR(64)  COLLATE utf8mb4_bin NOT NULL,
  key_text             VARCHAR(256) COLLATE utf8mb4_bin NOT NULL,      -- JSON array of the key values
  seq                  BIGINT       NOT NULL,
  PRIMARY KEY (tbl, key_text)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;
