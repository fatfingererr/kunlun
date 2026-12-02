-- Tasks of the funds (SQLite): the same tables, columns and keys as
-- migrations/mysql/0003_task.sql. task and task_account are upsert projections (one row per task,
-- one row per task and account); task_revision (one row per creation, change or removal) and
-- task_eval (one row per evaluation day and assignment) are append-only.

CREATE TABLE IF NOT EXISTS task (
  task_id              INTEGER NOT NULL,
  fund_code            TEXT    NOT NULL,
  rev                  INTEGER NOT NULL,
  market               TEXT    NOT NULL,
  symbol               TEXT    NOT NULL,
  symbol_name          TEXT    NULL,
  ccy                  TEXT    NOT NULL,
  goals                TEXT    NOT NULL,
  deadline             TEXT    NOT NULL,
  note                 TEXT    NULL,
  state                TEXT    NOT NULL,
  created_us           INTEGER NOT NULL,
  created_by           INTEGER NOT NULL,
  updated_us           INTEGER NOT NULL,
  updated_by           INTEGER NULL,
  closed_us            INTEGER NULL,
  PRIMARY KEY (task_id)
);
CREATE INDEX IF NOT EXISTS idx_task_fund ON task (fund_code, state, deadline);

CREATE TABLE IF NOT EXISTS task_account (
  task_id              INTEGER NOT NULL,
  full_account         TEXT    NOT NULL,
  fund_code            TEXT    NOT NULL,
  status               TEXT    NOT NULL,
  final                INTEGER NOT NULL,
  removed              INTEGER NOT NULL,
  assigned_rev         INTEGER NOT NULL,
  status_rev           INTEGER NOT NULL,
  removed_rev          INTEGER NULL,
  judged_from          TEXT    NOT NULL,
  baseline             TEXT    NULL,
  last_eval_day        TEXT    NULL,
  last_eval            TEXT    NULL,
  assigned_us          INTEGER NOT NULL,
  ended_us             INTEGER NULL,
  PRIMARY KEY (task_id, full_account)
);
CREATE INDEX IF NOT EXISTS idx_task_account_acct ON task_account (full_account, removed, status);

CREATE TABLE IF NOT EXISTS task_revision (
  task_id              INTEGER NOT NULL,
  rev                  INTEGER NOT NULL,
  fund_code            TEXT    NOT NULL,
  op                   TEXT    NOT NULL,
  changed              TEXT    NOT NULL,
  substantive          INTEGER NOT NULL,
  content              TEXT    NOT NULL,
  reopened             TEXT    NULL,
  reason               TEXT    NULL,
  actor_user_id        INTEGER NULL,
  actor_role           TEXT    NOT NULL,
  peer_ip              TEXT    NULL,
  request_id           TEXT    NULL,
  created_us           INTEGER NOT NULL,
  PRIMARY KEY (task_id, rev)
);
CREATE INDEX IF NOT EXISTS idx_task_revision_fund ON task_revision (fund_code, created_us);
CREATE INDEX IF NOT EXISTS idx_task_revision_time ON task_revision (created_us, task_id, rev);

CREATE TABLE IF NOT EXISTS task_eval (
  task_id              INTEGER NOT NULL,
  full_account         TEXT    NOT NULL,
  eval_day             TEXT    NOT NULL,
  fund_code            TEXT    NOT NULL,
  rev                  INTEGER NOT NULL,
  goals                TEXT    NOT NULL,
  deadline             TEXT    NOT NULL,
  status_before        TEXT    NOT NULL,
  status_after         TEXT    NOT NULL,
  final                INTEGER NOT NULL,
  basis                TEXT    NOT NULL,
  close_day            TEXT    NOT NULL,
  cost_exact           INTEGER NOT NULL,
  late                 INTEGER NOT NULL,
  figures              TEXT    NOT NULL,
  run_id               TEXT    NOT NULL,
  created_us           INTEGER NOT NULL,
  PRIMARY KEY (task_id, full_account, eval_day)
);
CREATE INDEX IF NOT EXISTS idx_task_eval_fund ON task_eval (fund_code, eval_day);
CREATE INDEX IF NOT EXISTS idx_task_eval_account ON task_eval (full_account, eval_day);
CREATE INDEX IF NOT EXISTS idx_task_eval_day ON task_eval (eval_day, task_id, full_account);
