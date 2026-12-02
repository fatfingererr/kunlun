-- Tasks of the funds (kunlun_system, MySQL 8.4): what a fund wants some of its accounts to hold
-- of one symbol by a deadline, every revision of it, and the daily judgement of every account
-- on it. Same conventions as 0001_system.sql: times are UTC unix microseconds, JSON values are
-- stored as text, booleans are SMALLINT 0/1, days are YYYY-MM-DD (Asia/Shanghai), identifier
-- columns use utf8mb4_bin.
--
-- task holds one row per task: the content of its current revision `rev`. task_account holds
-- one row per task and account: the status of the assignment, the revision it belongs to and
-- the newest judgement; an account added again after its removal takes over its row. Both are
-- upsert tables whose rows are never deleted.
--
-- task_revision is append-only: one row per creation, change or removal of a task (including
-- the removals kunlun-system makes when an account or a fund closes), with the full content
-- after it, so any revision reads on its own. task_eval is append-only: one row per evaluation
-- day and judged assignment, with the goals and deadline of the revision it applied; its key
-- makes a second judgement of the same day a duplicate.

CREATE TABLE IF NOT EXISTS task (
  task_id              BIGINT       NOT NULL,                          -- numbered by kunlun-system
  fund_code            CHAR(4)      COLLATE utf8mb4_bin NOT NULL,      -- never changes
  rev                  BIGINT       NOT NULL,                          -- current revision, the version a write names
  market               VARCHAR(8)   COLLATE utf8mb4_bin NOT NULL,      -- cna, fx
  symbol               VARCHAR(16)  COLLATE utf8mb4_bin NOT NULL,
  symbol_name          VARCHAR(32)  COLLATE utf8mb4_bin NULL,
  ccy                  CHAR(3)      COLLATE utf8mb4_bin NOT NULL,      -- currency of the symbol
  goals                TEXT         NOT NULL,                          -- JSON {"qty":{"cmp":"gte","value":20000},...}
  deadline             CHAR(10)     COLLATE utf8mb4_bin NOT NULL,      -- last day of the task, inclusive
  note                 VARCHAR(200) COLLATE utf8mb4_bin NULL,
  state                VARCHAR(16)  COLLATE utf8mb4_bin NOT NULL,      -- open, closed, removed
  created_us           BIGINT       NOT NULL,
  created_by           BIGINT       NOT NULL,                          -- user id
  updated_us           BIGINT       NOT NULL,
  updated_by           BIGINT       NULL,                              -- NULL for kunlun-system
  closed_us            BIGINT       NULL,
  PRIMARY KEY (task_id),
  KEY idx_task_fund (fund_code, state, deadline)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS task_account (
  task_id              BIGINT       NOT NULL,
  full_account         CHAR(11)     COLLATE utf8mb4_bin NOT NULL,
  fund_code            CHAR(4)      COLLATE utf8mb4_bin NOT NULL,
  status               VARCHAR(16)  COLLATE utf8mb4_bin NOT NULL,      -- in_progress, achieved, missed
  `final`              SMALLINT     NOT NULL,                          -- the status no longer changes under status_rev
  removed              SMALLINT     NOT NULL,                          -- removed from the task: no longer judged or shown
  assigned_rev         BIGINT       NOT NULL,                          -- revision that assigned the account
  status_rev           BIGINT       NOT NULL,                          -- revision the status belongs to
  removed_rev          BIGINT       NULL,
  judged_from          CHAR(10)     COLLATE utf8mb4_bin NOT NULL,      -- only evaluation days after it judge the assignment
  baseline             TEXT         NULL,                              -- JSON: the position when assigned; NULL when unread
  last_eval_day        CHAR(10)     COLLATE utf8mb4_bin NULL,
  last_eval            MEDIUMTEXT   NULL,                              -- JSON: the newest judgement
  assigned_us          BIGINT       NOT NULL,
  ended_us             BIGINT       NULL,                              -- when it became final or was removed
  PRIMARY KEY (task_id, full_account),
  KEY idx_task_account_acct (full_account, removed, status)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS task_revision (
  task_id              BIGINT       NOT NULL,
  rev                  BIGINT       NOT NULL,                          -- 1 for the creation, then +1 per revision
  fund_code            CHAR(4)      COLLATE utf8mb4_bin NOT NULL,
  op                   VARCHAR(16)  COLLATE utf8mb4_bin NOT NULL,      -- create, update, remove, system
  changed              TEXT         NOT NULL,                          -- JSON array of the changed fields
  substantive          SMALLINT     NOT NULL,                          -- market, symbol, goals or deadline changed
  content              MEDIUMTEXT   NOT NULL,                          -- JSON: the full content after the revision, with its accounts
  reopened             TEXT         NULL,                              -- JSON array: accounts set back to in_progress
  reason               VARCHAR(256) COLLATE utf8mb4_bin NULL,
  actor_user_id        BIGINT       NULL,                              -- NULL for kunlun-system
  actor_role           VARCHAR(16)  COLLATE utf8mb4_bin NOT NULL,      -- admin, manager, system
  peer_ip              VARCHAR(45)  COLLATE utf8mb4_bin NULL,
  request_id           VARCHAR(64)  COLLATE utf8mb4_bin NULL,          -- NULL for kunlun-system
  created_us           BIGINT       NOT NULL,
  PRIMARY KEY (task_id, rev),
  KEY idx_task_revision_fund (fund_code, created_us),
  KEY idx_task_revision_time (created_us, task_id, rev)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;

CREATE TABLE IF NOT EXISTS task_eval (
  task_id              BIGINT       NOT NULL,
  full_account         CHAR(11)     COLLATE utf8mb4_bin NOT NULL,
  eval_day             CHAR(10)     COLLATE utf8mb4_bin NOT NULL,      -- the day judged on
  fund_code            CHAR(4)      COLLATE utf8mb4_bin NOT NULL,
  rev                  BIGINT       NOT NULL,                          -- revision applied (the status_rev then)
  goals                TEXT         NOT NULL,                          -- JSON: the goals of that revision
  deadline             CHAR(10)     COLLATE utf8mb4_bin NOT NULL,      -- the deadline of that revision
  status_before        VARCHAR(16)  COLLATE utf8mb4_bin NOT NULL,      -- in_progress, achieved, missed
  status_after         VARCHAR(16)  COLLATE utf8mb4_bin NOT NULL,
  `final`              SMALLINT     NOT NULL,                          -- status_after is achieved or missed
  basis                VARCHAR(16)  COLLATE utf8mb4_bin NOT NULL,      -- day_open
  close_day            CHAR(10)     COLLATE utf8mb4_bin NOT NULL,      -- the day whose close was judged
  cost_exact           SMALLINT     NOT NULL,                          -- 0: the average cost is approximate
  late                 SMALLINT     NOT NULL,                          -- 1: not done at the scheduled time
  figures              MEDIUMTEXT   NOT NULL,                          -- JSON: what was read and computed
  run_id               VARCHAR(64)  COLLATE utf8mb4_bin NOT NULL,      -- the evaluation run
  created_us           BIGINT       NOT NULL,
  PRIMARY KEY (task_id, full_account, eval_day),
  KEY idx_task_eval_fund (fund_code, eval_day),
  KEY idx_task_eval_account (full_account, eval_day),
  KEY idx_task_eval_day (eval_day, task_id, full_account)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_ai_ci;
