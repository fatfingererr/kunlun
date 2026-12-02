-- The system domain (SQLite): the same tables, columns and keys as
-- migrations/mysql/0001_system.sql. The file is the system store's buffer while the NAS is
-- unreachable, or its primary when kunlun-data runs without MySQL.
--
-- Integer and boolean columns are INTEGER; text, JSON and decimals are TEXT (a decimal keeps the
-- exact string kunlun-system sent; read it with CAST(col AS CHAR) on either backend). SQLite
-- compares text with the BINARY collation, which matches the utf8mb4_bin identifier columns on
-- MySQL. As there, upsert tables have no unique key besides the primary key and the append-only
-- tables carry their sequence numbers as unique keys; `before`, `after` and `view` are quoted.

CREATE TABLE IF NOT EXISTS sys_user (
  id                   INTEGER NOT NULL,
  username             TEXT    NOT NULL,
  display_name         TEXT    NOT NULL,
  role                 TEXT    NOT NULL,
  status               TEXT    NOT NULL,
  password_hash        TEXT    NOT NULL,
  must_change_password INTEGER NOT NULL,
  failed_logins        INTEGER NOT NULL,
  locked_until_us      INTEGER NULL,
  created_us           INTEGER NOT NULL,
  created_by           INTEGER NULL,
  updated_us           INTEGER NOT NULL,
  last_login_us        INTEGER NULL,
  version              INTEGER NOT NULL,
  PRIMARY KEY (id)
);
CREATE INDEX IF NOT EXISTS idx_user_username ON sys_user (username);

CREATE TABLE IF NOT EXISTS sys_user_fund (
  user_id              INTEGER NOT NULL,
  fund_code          TEXT    NOT NULL,
  granted_us           INTEGER NOT NULL,
  granted_by           INTEGER NULL,
  PRIMARY KEY (user_id, fund_code)
);
CREATE INDEX IF NOT EXISTS idx_user_fund_fund ON sys_user_fund (fund_code);

CREATE TABLE IF NOT EXISTS sys_fund (
  code                 TEXT    NOT NULL,
  name                 TEXT    NOT NULL,
  status               TEXT    NOT NULL,
  next_account_seq     INTEGER NOT NULL,
  risk_defaults        TEXT    NULL,
  created_us           INTEGER NOT NULL,
  created_by           INTEGER NULL,
  updated_us           INTEGER NOT NULL,
  version              INTEGER NOT NULL,
  PRIMARY KEY (code)
);

CREATE TABLE IF NOT EXISTS sys_account (
  full_account         TEXT    NOT NULL,
  fund_code          TEXT    NOT NULL,
  seq                  INTEGER NOT NULL,
  name                 TEXT    NOT NULL,
  status               TEXT    NOT NULL,
  markets              TEXT    NOT NULL,
  password_hash        TEXT    NULL,
  must_change_password INTEGER NOT NULL,
  dma                  TEXT    NULL,
  risk                 TEXT    NULL,
  created_us           INTEGER NOT NULL,
  created_by           INTEGER NULL,
  updated_us           INTEGER NOT NULL,
  closed_us            INTEGER NULL,
  version              INTEGER NOT NULL,
  PRIMARY KEY (full_account)
);
CREATE INDEX IF NOT EXISTS idx_account_fund ON sys_account (fund_code, seq);

CREATE TABLE IF NOT EXISTS manager_session (
  token_hash           TEXT    NOT NULL,
  user_id              INTEGER NOT NULL,
  created_us           INTEGER NOT NULL,
  expires_us           INTEGER NOT NULL,
  last_seen_us         INTEGER NOT NULL,
  peer_ip              TEXT    NULL,
  revoked              INTEGER NOT NULL,
  PRIMARY KEY (token_hash)
);
CREATE INDEX IF NOT EXISTS idx_session_user ON manager_session (user_id);

CREATE TABLE IF NOT EXISTS directory_publication (
  generation           INTEGER NOT NULL,
  published_us         INTEGER NOT NULL,
  reason               TEXT    NOT NULL,
  actor_user_id        INTEGER NULL,
  ledger_hwm           INTEGER NOT NULL,
  account_count        INTEGER NOT NULL,
  base_generation      INTEGER NULL,
  effective_days       TEXT    NULL,
  digest_auth          TEXT    NOT NULL,
  digest_trading       TEXT    NOT NULL,
  digest_funding       TEXT    NOT NULL,
  payload_auth         TEXT    NULL,
  payload_trading      TEXT    NULL,
  payload_funding      TEXT    NULL,
  PRIMARY KEY (generation)
);

CREATE TABLE IF NOT EXISTS directory_ack (
  ack_uid              TEXT    NOT NULL,
  generation           INTEGER NOT NULL,
  consumer             TEXT    NOT NULL,
  `view`               TEXT    NOT NULL,
  status               TEXT    NOT NULL,
  digest               TEXT    NOT NULL,
  detail               TEXT    NULL,
  ts_us                INTEGER NOT NULL,
  PRIMARY KEY (ack_uid)
);
CREATE INDEX IF NOT EXISTS idx_ack_generation ON directory_ack (generation);

CREATE TABLE IF NOT EXISTS audit_log (
  audit_uid            TEXT    NOT NULL,
  audit_seq            INTEGER NOT NULL,
  ts_us                INTEGER NOT NULL,
  fund_code          TEXT    NULL,
  actor_user_id        INTEGER NULL,
  actor_role           TEXT    NULL,
  peer_ip              TEXT    NULL,
  op                   TEXT    NOT NULL,
  target               TEXT    NOT NULL,
  request_id           TEXT    NULL,
  `before`             TEXT    NULL,
  `after`              TEXT    NULL,
  result               TEXT    NOT NULL,
  detail               TEXT    NULL,
  PRIMARY KEY (audit_uid),
  CONSTRAINT uk_audit_seq UNIQUE (audit_seq)
);
CREATE INDEX IF NOT EXISTS idx_audit_fund_seq ON audit_log (fund_code, audit_seq);
CREATE INDEX IF NOT EXISTS idx_audit_ts ON audit_log (ts_us);

CREATE TABLE IF NOT EXISTS ledger_txn (
  txn_uid              TEXT    NOT NULL,
  txn_seq              INTEGER NOT NULL,
  kind                 TEXT    NOT NULL,
  zeroing              INTEGER NOT NULL,
  fund_code          TEXT    NOT NULL,
  from_holder          TEXT    NOT NULL,
  to_holder            TEXT    NOT NULL,
  asset_kind           TEXT    NOT NULL,
  ccy                  TEXT    NULL,
  market               TEXT    NULL,
  symbol               TEXT    NULL,
  req_amount_minor     INTEGER NULL,
  req_qty              INTEGER NULL,
  cost_px              TEXT    NULL,
  cost_fee             TEXT    NULL,
  cost_tax             TEXT    NULL,
  partial_policy       TEXT    NULL,
  actor_user_id        INTEGER NOT NULL,
  actor_username       TEXT    NOT NULL,
  actor_role           TEXT    NOT NULL,
  request_id           TEXT    NOT NULL,
  reason               TEXT    NOT NULL,
  peer_ip              TEXT    NULL,
  session_id           INTEGER NULL,
  client_version       TEXT    NULL,
  reverses_txn_uid     TEXT    NULL,
  write_set_uid        TEXT    NOT NULL,
  created_us           INTEGER NOT NULL,
  PRIMARY KEY (txn_uid),
  CONSTRAINT uk_txn_seq UNIQUE (txn_seq),
  CONSTRAINT uk_txn_request UNIQUE (actor_user_id, request_id)
);
CREATE INDEX IF NOT EXISTS idx_txn_fund_seq ON ledger_txn (fund_code, txn_seq);

CREATE TABLE IF NOT EXISTS ledger_event (
  event_uid            TEXT    NOT NULL,
  event_seq            INTEGER NOT NULL,
  txn_uid              TEXT    NOT NULL,
  state_from           TEXT    NOT NULL,
  state_to             TEXT    NOT NULL,
  event_kind           TEXT    NOT NULL,
  generation           INTEGER NULL,
  applied_amount_minor INTEGER NULL,
  applied_qty          INTEGER NULL,
  cut_amount_minor     INTEGER NULL,
  cut_qty              INTEGER NULL,
  reason_code          TEXT    NULL,
  reason_text          TEXT    NULL,
  source               TEXT    NOT NULL,
  actor_user_id        INTEGER NULL,
  actor_role           TEXT    NULL,
  consumer_ref         TEXT    NULL,
  write_set_uid        TEXT    NOT NULL,
  ts_us                INTEGER NOT NULL,
  PRIMARY KEY (event_uid),
  CONSTRAINT uk_event_seq UNIQUE (event_seq)
);
CREATE INDEX IF NOT EXISTS idx_event_txn ON ledger_event (txn_uid, event_seq);
CREATE INDEX IF NOT EXISTS idx_event_ts ON ledger_event (ts_us);

CREATE TABLE IF NOT EXISTS ledger_posting (
  posting_uid          TEXT    NOT NULL,
  posting_seq          INTEGER NOT NULL,
  event_uid            TEXT    NOT NULL,
  txn_uid              TEXT    NOT NULL,
  holder               TEXT    NOT NULL,
  bucket               TEXT    NOT NULL,
  fund_code          TEXT    NOT NULL,
  asset_kind           TEXT    NOT NULL,
  ccy                  TEXT    NULL,
  market               TEXT    NULL,
  symbol               TEXT    NULL,
  delta_minor          INTEGER NULL,
  delta_qty            INTEGER NULL,
  ts_us                INTEGER NOT NULL,
  PRIMARY KEY (posting_uid),
  CONSTRAINT uk_posting_seq UNIQUE (posting_seq)
);
CREATE INDEX IF NOT EXISTS idx_posting_event ON ledger_posting (event_uid);
CREATE INDEX IF NOT EXISTS idx_posting_txn ON ledger_posting (txn_uid);
CREATE INDEX IF NOT EXISTS idx_posting_holder ON ledger_posting (holder, bucket);

CREATE TABLE IF NOT EXISTS ledger_lot (
  lot_move_uid         TEXT    NOT NULL,
  lot_seq              INTEGER NOT NULL,
  posting_uid          TEXT    NOT NULL,
  batch_id             TEXT    NOT NULL,
  qty                  INTEGER NOT NULL,
  px                   TEXT    NOT NULL,
  fee                  TEXT    NOT NULL,
  tax                  TEXT    NOT NULL,
  origin_day           INTEGER NOT NULL,
  ts_us                INTEGER NOT NULL,
  PRIMARY KEY (lot_move_uid),
  CONSTRAINT uk_lot_seq UNIQUE (lot_seq)
);
CREATE INDEX IF NOT EXISTS idx_lot_posting ON ledger_lot (posting_uid);
CREATE INDEX IF NOT EXISTS idx_lot_batch ON ledger_lot (batch_id);

CREATE TABLE IF NOT EXISTS bank_cash (
  fund_code          TEXT    NOT NULL,
  ccy                  TEXT    NOT NULL,
  free_minor           INTEGER NOT NULL,
  reserved_minor       INTEGER NOT NULL,
  recalling_minor      INTEGER NOT NULL,
  updated_us           INTEGER NOT NULL,
  PRIMARY KEY (fund_code, ccy)
);

CREATE TABLE IF NOT EXISTS bank_lot (
  fund_code          TEXT    NOT NULL,
  batch_id             TEXT    NOT NULL,
  market               TEXT    NOT NULL,
  symbol               TEXT    NOT NULL,
  free_qty             INTEGER NOT NULL,
  reserved_qty         INTEGER NOT NULL,
  px                   TEXT    NOT NULL,
  fee                  TEXT    NOT NULL,
  tax                  TEXT    NOT NULL,
  origin_day           INTEGER NOT NULL,
  updated_us           INTEGER NOT NULL,
  PRIMARY KEY (fund_code, batch_id)
);

CREATE TABLE IF NOT EXISTS account_funding (
  full_account         TEXT    NOT NULL,
  asset_key            TEXT    NOT NULL,
  fund_code          TEXT    NOT NULL,
  asset_kind           TEXT    NOT NULL,
  ccy                  TEXT    NULL,
  market               TEXT    NULL,
  symbol               TEXT    NULL,
  net_amount_minor     INTEGER NULL,
  net_qty              INTEGER NULL,
  updated_us           INTEGER NOT NULL,
  PRIMARY KEY (full_account, asset_key)
);
CREATE INDEX IF NOT EXISTS idx_funding_fund ON account_funding (fund_code);

CREATE TABLE IF NOT EXISTS ledger_txn_state (
  txn_uid              TEXT    NOT NULL,
  state                TEXT    NOT NULL,
  applied_amount_minor INTEGER NULL,
  applied_qty          INTEGER NULL,
  cut_amount_minor     INTEGER NULL,
  cut_qty              INTEGER NULL,
  generation           INTEGER NULL,
  last_event_seq       INTEGER NOT NULL,
  updated_us           INTEGER NOT NULL,
  PRIMARY KEY (txn_uid)
);
CREATE INDEX IF NOT EXISTS idx_txn_state_state ON ledger_txn_state (state);

CREATE TABLE IF NOT EXISTS system_store_head (
  id                   INTEGER NOT NULL,
  writer_epoch         INTEGER NOT NULL,
  head_seq             INTEGER NOT NULL,
  last_write_set_uid   TEXT    NULL,
  updated_us           INTEGER NOT NULL,
  PRIMARY KEY (id)
);

CREATE TABLE IF NOT EXISTS system_write_set (
  write_set_uid        TEXT    NOT NULL,
  epoch                INTEGER NOT NULL,
  seq_from             INTEGER NOT NULL,
  seq_to               INTEGER NOT NULL,
  row_count            INTEGER NOT NULL,
  digest               TEXT    NOT NULL,
  committed_us         INTEGER NOT NULL,
  PRIMARY KEY (write_set_uid),
  CONSTRAINT uk_write_set_from UNIQUE (seq_from)
);
CREATE INDEX IF NOT EXISTS idx_write_set_to ON system_write_set (seq_to);

CREATE TABLE IF NOT EXISTS system_buffer_log (
  write_set_uid        TEXT    NOT NULL,
  seq_from             INTEGER NOT NULL,
  seq_to               INTEGER NOT NULL,
  epoch                INTEGER NOT NULL,
  row_count            INTEGER NOT NULL,
  body                 TEXT    NOT NULL,
  buffered_us          INTEGER NOT NULL,
  replayed_us          INTEGER NULL,
  PRIMARY KEY (write_set_uid),
  CONSTRAINT uk_buffer_log_from UNIQUE (seq_from)
);

CREATE TABLE IF NOT EXISTS system_buffer_tombstone (
  tbl                  TEXT    NOT NULL,
  key_text             TEXT    NOT NULL,
  seq                  INTEGER NOT NULL,
  PRIMARY KEY (tbl, key_text)
);
