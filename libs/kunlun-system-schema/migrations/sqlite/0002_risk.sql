-- Risk control of the accounts (SQLite): the same tables, columns and keys as
-- migrations/mysql/0002_risk.sql. risk_setting_event is append-only (one row per changed limit or
-- symbol of one write); risk_baseline holds one row per risk day and account.

CREATE TABLE IF NOT EXISTS risk_setting_event (
  event_id             INTEGER NOT NULL,
  day                  TEXT    NOT NULL,
  full_account         TEXT    NOT NULL,
  fund_code            TEXT    NOT NULL,
  version              INTEGER NOT NULL,
  op                   TEXT    NOT NULL,
  target_kind          TEXT    NOT NULL,
  ccy                  TEXT    NULL,
  market               TEXT    NULL,
  symbol               TEXT    NULL,
  target_key           TEXT    NOT NULL,
  before_json          TEXT    NULL,
  after_json           TEXT    NOT NULL,
  base_json            TEXT    NULL,
  reason               TEXT    NULL,
  actor_user_id        INTEGER NULL,
  actor_role           TEXT    NOT NULL,
  peer_ip              TEXT    NULL,
  request_id           TEXT    NOT NULL,
  created_us           INTEGER NOT NULL,
  PRIMARY KEY (event_id),
  CONSTRAINT uk_risk_event_target UNIQUE (full_account, version, target_key)
);
CREATE INDEX IF NOT EXISTS idx_risk_event_account ON risk_setting_event (full_account, created_us);
CREATE INDEX IF NOT EXISTS idx_risk_event_fund ON risk_setting_event (fund_code, event_id);

CREATE TABLE IF NOT EXISTS risk_baseline (
  day                  TEXT    NOT NULL,
  full_account         TEXT    NOT NULL,
  fund_code            TEXT    NOT NULL,
  cash_json            TEXT    NOT NULL,
  positions_json       TEXT    NOT NULL,
  markets              TEXT    NOT NULL,
  modes                TEXT    NULL,
  reply_seq_hwm        INTEGER NULL,
  generation           INTEGER NOT NULL,
  funding_generation   INTEGER NOT NULL,
  synced_us            INTEGER NOT NULL,
  PRIMARY KEY (day, full_account)
);
