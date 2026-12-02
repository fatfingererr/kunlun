/**
 * Shapes of the manager protocol as the window receives them through the Tauri commands.
 *
 * They mirror `kunlun_common::manager` (operations, records, events) and
 * `kunlun_manager_client` (answers, retry queue, client events). Units follow the protocol:
 * bank and transfer cash amounts are integer minor units (`*_minor`), share quantities are
 * shares (`*_qty`), PnL figures and position cash are decimal strings in whole currency units,
 * prices, fees and taxes are decimal strings, server times are UTC unix microseconds (`*_us`)
 * and the client's queue times are unix milliseconds (`*_ms`).
 */

export type Role = 'admin' | 'manager'
export type UserStatus = 'active' | 'disabled'
export type FundStatus = 'active' | 'closed'
export type AccountStatus = 'active' | 'suspended' | 'closed'
export type Market = 'cna' | 'fx'
export type StoreMode =
  | 'normal'
  | 'in_doubt'
  | 'data_unavailable'
  | 'data_starting'
  | 'degraded'
  | 'blocked'
export type StoreUnavailableReason =
  | 'data_unavailable'
  | 'data_starting'
  | 'in_doubt'
  | 'degraded'
export type TransferKind = 'fund' | 'defund' | 'allocate' | 'recall' | 'reverse'
export type TransferState =
  | 'requested'
  | 'pending'
  | 'effective'
  | 'partial'
  | 'rejected'
  | 'cancelled'
export type LedgerEventKind =
  | 'executed'
  | 'request_rejected'
  | 'reserved'
  | 'accepted'
  | 'published'
  | 'applied'
  | 'applied_partial'
  | 'apply_rejected'
  | 'cancelled'
  | 'reversed_by'
export type EventSource = 'manager_app' | 'scheduler' | 'position' | 'system'
export type Bucket = 'ext' | 'free' | 'reserved' | 'net_funded'
export type PartialPolicy = 'allow' | 'deny'
export type PublishReason =
  | 'scheduled'
  | 'catch_up'
  | 'manual'
  | 'security'
  | 'emergency'
  | 'risk'
  | 'task'
export type DirectoryView = 'auth' | 'trading' | 'funding'
export type AckStatus = 'applied' | 'rejected' | 'stale'
export type ChildState =
  | 'starting'
  | 'running'
  | 'exited'
  | 'restarting'
  | 'gave_up'
  | 'stopped'
  | 'disabled'
export type DataStoreMode =
  | 'starting'
  | 'direct'
  | 'buffered'
  | 'replaying'
  | 'sqlite'
export type NasState = 'up' | 'down' | 'none'

/** A cash or share asset; flattened into the records that carry it. */
export type Asset =
  | { asset_kind: 'cash'; ccy: string }
  | { asset_kind: 'stock'; market: Market; symbol: string }

export type Page<T> = {
  items: T[]
  next_cursor?: string | null
  has_more: boolean
}

export type UserRef = { id: number; username: string; display_name: string }

export type UserView = {
  id: number
  username: string
  display_name: string
  role: Role
  status: UserStatus
  must_change_password: boolean
  funds: string[]
  locked_until_us?: number | null
  created_us: number
  created_by?: number | null
  updated_us: number
  last_login_us?: number | null
  version: number
}

export type FundView = {
  code: string
  name: string
  status: FundStatus
  next_account_seq: number
  account_count: number
  managers: UserRef[]
  created_us: number
  updated_us: number
  version: number
}

export type AccountView = {
  full_account: string
  fund_code: string
  seq: number
  name: string
  status: AccountStatus
  markets: Market[]
  must_change_password: boolean
  dma: boolean
  created_us: number
  updated_us: number
  closed_us?: number | null
  version: number
  published_generation?: number | null
  pending_publish: boolean
  pending_persist: boolean
}

export type BankCash = {
  ccy: string
  free_minor: number
  reserved_minor: number
  recalling_minor: number
}

export type BankLot = {
  batch_id: string
  market: Market
  symbol: string
  free_qty: number
  reserved_qty: number
  px: string
  fee: string
  tax: string
  origin_day: number
}

export type BankView = {
  fund_code: string
  cash: BankCash[]
  lots: BankLot[]
  head_seq: number
}

export type LedgerTxnRow = Asset & {
  txn_uid: string
  txn_seq: number
  kind: TransferKind
  zeroing: boolean
  fund_code: string
  from_holder: string
  to_holder: string
  req_amount_minor?: number | null
  req_qty?: number | null
  cost_px?: string | null
  cost_fee?: string | null
  cost_tax?: string | null
  partial_policy?: PartialPolicy | null
  actor_user_id: number
  actor_username: string
  actor_role: Role
  request_id: string
  reason: string
  reverses_txn_uid?: string | null
  created_us: number
  /**
   * Cost basis of a transfer of shares: price per share in the trading currency, without fee or
   * tax (`null` for cash, other kinds and transfers of shares requested without one).
   */
  basis_px?: string | null
}

export type TxnStateRow = {
  txn_uid: string
  state: TransferState
  applied_amount_minor?: number | null
  applied_qty?: number | null
  cut_amount_minor?: number | null
  cut_qty?: number | null
  generation?: number | null
  last_event_seq: number
  updated_us: number
  /**
   * Bank transfer PnL of the event that applied a transfer of shares at a cost basis (signed
   * decimal string in CNY; `"0"` for a recall); `null` before it applies and for every other
   * transfer.
   */
  transfer_pnl?: string | null
}

export type TransferView = {
  txn: LedgerTxnRow
  state: TxnStateRow
  pending_replay: boolean
}

export type LedgerEventRow = Asset & {
  event_uid: string
  event_seq: number
  txn_uid: string
  state_from: TransferState
  state_to: TransferState
  event_kind: LedgerEventKind
  generation?: number | null
  applied_amount_minor?: number | null
  applied_qty?: number | null
  cut_amount_minor?: number | null
  cut_qty?: number | null
  reason_code?: string | null
  reason_text?: string | null
  source: EventSource
  actor_user_id?: number | null
  actor_role?: Role | null
  ts_us: number
  /**
   * Bank transfer PnL booked by this event: set on the event that applied a transfer of shares at
   * a cost basis (signed decimal string in CNY), `null` on every other event.
   */
  transfer_pnl?: string | null
  txn_kind: TransferKind
  fund_code: string
  from_holder: string
  to_holder: string
  req_amount_minor?: number | null
  req_qty?: number | null
  pending_replay: boolean
}

export type LedgerPostingRow = Asset & {
  posting_uid: string
  posting_seq: number
  event_uid: string
  txn_uid: string
  holder: string
  bucket: Bucket
  fund_code: string
  delta_minor?: number | null
  delta_qty?: number | null
  ts_us: number
}

export type LedgerLotRow = {
  lot_move_uid: string
  lot_seq: number
  posting_uid: string
  batch_id: string
  qty: number
  px: string
  fee: string
  tax: string
  origin_day: number
  ts_us: number
}

export type LedgerTxnDetail = {
  txn: LedgerTxnRow
  state: TxnStateRow
  events: LedgerEventRow[]
  postings: LedgerPostingRow[]
  lots: LedgerLotRow[]
  pending_replay: boolean
}

export type AuditRow = {
  audit_uid: string
  audit_seq: number
  ts_us: number
  fund_code?: string | null
  actor_user_id?: number | null
  actor_role?: Role | null
  peer_ip?: string | null
  op: string
  target: string
  request_id?: string | null
  before?: unknown
  after?: unknown
  result: string
  detail?: unknown
  pending_replay: boolean
}

export type ViewDigests = { auth: string; trading: string; funding: string }

export type PublicationRow = {
  generation: number
  published_us: number
  reason: PublishReason
  actor_user_id?: number | null
  ledger_hwm: number
  account_count: number
  digests: ViewDigests
  base_generation?: number | null
  pending_replay: boolean
}

export type ConsumerStatus = {
  consumer: string
  view: DirectoryView
  connected: boolean
  acked_generation?: number | null
  status?: AckStatus | null
  last_ack_us?: number | null
  detail?: string | null
}

export type DirectoryStatus = {
  generation?: number | null
  published_us?: number | null
  reason?: PublishReason | null
  account_count: number
  pending_changes: number
  next_publish_us?: number | null
  waiting_for_data: boolean
  consumers: ConsumerStatus[]
}

export type PublishResult = {
  generation: number
  published_us: number
  account_count: number
}

export type InDoubtRef = { txn_uid?: string | null; write_set_uid: string }

export type DataStatus = {
  mode: DataStoreMode
  nas: NasState
  epoch: number
  head_seq: number
  buffer_rows: number
  buffer_oldest_us?: number | null
  last_replay_us?: number | null
  replayed_to_seq?: number | null
  last_check?: 'ok' | 'mismatch' | null
}

export type LauncherChildView = {
  name: string
  state: ChildState
  pid?: number | null
  restarts: number
  restart_burst: number
  last_exit_code?: number | null
  last_exit_us?: number | null
  next_restart_us?: number | null
}

export type EmergencyStatus = {
  pending_records: number
  last_generation?: number | null
  oldest_pending_us?: number | null
}

export type StoreStatusView = {
  mode: StoreMode
  since_us: number
  reason?: string | null
  epoch?: number | null
  head_seq: number
  in_doubt?: InDoubtRef | null
  data?: DataStatus | null
  launcher: LauncherChildView[]
  emergency: EmergencyStatus
}

/** PnL figures: decimal strings in whole units of the row's currency. */
export type PnlFigures = {
  carry: string
  trading: string
  day_pnl: string
  fee: string
  tax: string
  day_net: string
  realized: string
  unrealized: string
  market_value: string
  cum_realized: string
  cum_fee: string
  cum_tax: string
}

export type PnlRow = PnlFigures & {
  level: number | string
  node_key: string
  fund?: string
  full_account?: string
  market: Market
  ccy: string
  trading_day?: number | null
  accounts?: number
  funds?: number
  /** Mark price (symbol rows). */
  mark?: string | null
  /** Time of the mark's source price, UTC unix microseconds (symbol rows). */
  mark_ts_us?: number | null
  /** Position quantity (symbol rows). */
  qty?: number | null
  /** Established cost: FIFO cost of the shares held, fees and taxes included, per share. */
  avg_cost?: string | null
  /** Liquidation cost of the running round: its closes net of charges per closed share. */
  lc?: string | null
  /** Quantity closed in the running round. */
  lc_qty?: number | null
  /** Start day of the running round (`YYYYMMDD`, 0 = held before tracking); absent when flat. */
  round_since_day?: number | null
  /** Liquidation cost of the round that ended on the trading day. */
  ended_lc?: string | null
  /** Quantity closed in the round that ended on the trading day. */
  ended_qty?: number | null
  /**
   * Start day (`YYYYMMDD`) of the node's drawdown window: a position's running round, an account's
   * or a fund's series since its first close; absent without a window.
   */
  dd_since_day?: number | null
  /** P&L to date (`cum_realized + unrealized`) when the window started. */
  dd_base?: string | null
  /** Highest P&L to date of the window, the row's own mark included. */
  dd_peak?: string | null
  /** Max drawdown amount of the window: the largest fall from `dd_peak`, the row's mark included. */
  mdd?: string | null
  /**
   * Denominator of the max drawdown percentage: the account's net cash allocations in the row's
   * currency (a position takes its account's), their sum for a fund; absent without a cash record.
   */
  mdd_capital?: string | null
  /** Max drawdown amount of the round that ended on the trading day (symbol rows). */
  ended_mdd?: string | null
  /** P&L of the round that ended on the trading day (symbol rows). */
  ended_round_pnl?: string | null
  /**
   * The fund's bank transfer PnL (`pnl.fund`, the A-share row in CNY only): of the row's trading
   * day and in total.
   */
  transfer_pnl?: TransferPnl | null
  /**
   * Cash of the node's accounts in the row's currency (total, fund and account rows); absent
   * without a cash record, on other levels and from a position service that does not report it.
   */
  cash?: CashSums
  /**
   * The day's fills of the node's tracks matched against each other, added up (total, fund and
   * account rows); absent on other levels and from a position service that does not report it.
   */
  intraday_sum?: IntradaySum
  /**
   * Whether the row's trading day is a trading day of its market by the position service's
   * calendar (total, fund and account rows); absent on other levels and from a position service
   * that does not report it.
   */
  session?: boolean
  [extra: string]: unknown
}

/**
 * The day's fills of one track matched against each other, first in, first out, in ExecID order
 * (`intraday` of a symbol row): the round trips (shares, and the notionals of their buys and
 * sells) and the rest of the fills, all of one side (signed shares, + bought, − sold, and the
 * signed notional, + for buys, − for sells).
 */
export type IntradayFigures = {
  round_qty: number
  round_buy_amt: string
  round_sell_amt: string
  open_qty: number
  open_cost: string
}

/**
 * The matched fills of a node's tracks added up (kunlun-common `IntradaySum`, decimal strings,
 * gross of fee and tax): `realized`, the round trips (`Σ round_sell_amt − round_buy_amt`),
 * `unrealized`, the unmatched fills at each track's mark (`Σ open_qty × mark − open_cost`), and
 * `partial` when a track that traded on the day no longer keeps every fill of it, so its share is
 * left out of both sums.
 */
export type IntradaySum = {
  realized: string
  unrealized: string
  partial: boolean
}

/**
 * The cash of the accounts behind a total, fund or account row in the row's currency
 * (kunlun-common `CashSums`, decimal strings in whole units): the net cash allocations
 * (`transfers`, the `初始资金`), the cash moved by A-share fills (`flows`) and `cash`, those two
 * plus the FX PnL realized since first booked.
 */
export type CashSums = {
  transfers: string
  flows: string
  cash: string
}

/**
 * The cash of a fund's accounts in one currency on `pnl.fund_board` (kunlun-common `FundCashRow`):
 * the sums of kunlun-position's cash rows of the fund in `ccy`, `accounts` the rows added up.
 */
export type FundCashRow = CashSums & {
  ccy: string
  accounts: number
}

/**
 * The cash of a fund's accounts at the end of a day of `pnl.fund_days` (kunlun-common `DayCash`):
 * the parts of {@link CashSums}, each `null` when it is not known.
 */
export type DayCash = {
  transfers: string | null
  flows: string | null
  cash: string | null
}

/**
 * Parameters of `pnl.fund_board` (kunlun-common `PnlFundBoard`): `ccy` only this currency,
 * `all_symbols` every track of the fund (left out: the active tracks only).
 */
export type FundBoardParams = {
  fund: string
  market: Market
  ccy?: string
  all_symbols?: true
}

/**
 * Parameters of `pnl.fund_days` (kunlun-common `PnlFundDays`): `ccy` left out for CNY in the
 * A-share market; days `YYYYMMDD`, inclusive, `from_day` left out for `to_day` three years back
 * and `to_day` for the day before today; at most three years.
 */
export type FundDaysParams = {
  fund: string
  market: Market
  ccy?: string
  from_day?: number
  to_day?: number
}

/**
 * `pnl.fund_board`: today's PnL of one fund in one market and currency, read from
 * kunlun-position at once: the fund's rows, the cash of its accounts added up per currency and
 * its symbol rows (the active tracks, every track with `all_symbols`). `session` holds the market
 * asked for: whether today is a trading day; `as_of_us` is the oldest of the reads.
 */
export type PnlFundBoardAnswer = {
  as_of_us: number
  trading_days: Record<string, number | null>
  session: Record<string, boolean>
  fund: PnlRow[]
  cash: FundCashRow[]
  symbols: PnlRow[]
}

/**
 * The drawdown window of a fund at the end of a day and its denominator (kunlun-common
 * `DayDrawdown`): start day, P&L to date at the start (`base`), highest P&L to date (`peak`),
 * largest fall from it (`mdd`) and the deposits (`capital`, the `mdd_capital` of the day); a part
 * not known is `null`.
 */
export type FundDayDrawdown = {
  since_day: number | null
  base: string | null
  peak: string | null
  mdd: string | null
  capital: string | null
}

/**
 * A part of a day of `pnl.fund_days` worked out instead of read from the day's summary
 * (`market_value`, `intraday`, `flows`, `transfers`), or a check the worked-out cash failed:
 * `cash_mismatch` (`cash.flows` and `cash.cash` are `null`), `transfers_mismatch`
 * (`cash.transfers` and `cash.cash` are `null`).
 */
export type FundDayPart =
  | 'market_value'
  | 'intraday'
  | 'flows'
  | 'transfers'
  | 'cash_mismatch'
  | 'transfers_mismatch'

/**
 * One calendar day of a fund in one market and currency (`pnl.fund_days`, kunlun-common
 * `FundDayView`): the end-of-day figures of its fund row (`figures`, `market_value` included), the
 * day's matched fills added up, its cash, its drawdown window, its bank transfer PnL (the A-share
 * market in CNY only) and whether it was a trading day (`session`, from the position service's
 * calendar, `session_source` `position`, or Monday to Friday for a day stored without a day
 * summary, `weekday`). `derived` names the parts worked out from the symbol rows, the fills and
 * the ledger, and the checks they failed.
 */
export type FundDayRow = {
  trading_day: number
  session: boolean
  session_source: 'position' | 'weekday'
  revision: number
  version: number
  accounts: number | null
  figures: PnlFigures
  intraday: IntradaySum | null
  cash: DayCash | null
  drawdown: FundDayDrawdown | null
  transfer_pnl?: TransferPnl
  derived: FundDayPart[]
}

/** The derived cash of one account against kunlun-position's cash of today. */
export type AccountCashCheck = {
  full_account: string
  /** The flows of all its fills (kunlun-data); `null` where no flows are derived. */
  flows: string | null
  position_flows: string
  /** The cash transfers applied to it (kunlun-system's ledger). */
  transfers: string
  position_transfers: string
}

/**
 * Whether the derived cash of a fund's accounts agrees with kunlun-position's cash of today
 * (kunlun-common `FundDaysCheck`): `flows_match` (`null` where no flows are derived) and
 * `transfers_match` for every account; `detail` says why there was nothing to compare with.
 */
export type FundDaysCheck = {
  flows_match: boolean | null
  transfers_match: boolean
  checked_us: number
  accounts: AccountCashCheck[]
  detail?: string
}

/**
 * `pnl.fund_days`: the ended days of a fund in one market and currency, oldest first, within the
 * range read (`from_day`, `to_day`); `check` comes with the answer when a day of it is derived.
 */
export type PnlFundDaysAnswer = {
  fund: string
  market: Market
  ccy: string
  as_of_us: number
  from_day: number
  to_day: number
  days: FundDayRow[]
  check?: FundDaysCheck
}

/**
 * Parameters of `pnl.account_days` (kunlun-common `PnlAccountDays`): those of
 * {@link FundDaysParams} with the account in place of the fund.
 */
export type AccountDaysParams = Omit<FundDaysParams, 'fund'> & {
  full_account: string
}

/**
 * One calendar day of an account in one market and currency (`pnl.account_days`): a day of
 * {@link FundDayRow} of the account's own rows, without the bank transfer PnL (the fund's).
 */
export type AccountDayRow = Omit<FundDayRow, 'transfer_pnl'>

/**
 * `pnl.account_days`: the ended days of one account in one market and currency, as
 * {@link PnlFundDaysAnswer} gives them for a fund; `fund` is the account's fund and `check`
 * covers that account only.
 */
export type PnlAccountDaysAnswer = Omit<PnlFundDaysAnswer, 'days'> & {
  full_account: string
  days: AccountDayRow[]
}

/** Bank transfer PnL of a fund, decimal strings in CNY. */
export type TransferPnl = {
  /** Of the transfers applied on the row's trading day. */
  day: string
  /** Of every transfer. */
  cum: string
}

export type LotRow = {
  trading_day?: number | null
  market: Market
  fund: string
  full_account: string
  symbol: string
  ccy: string
  open_exec_id: string
  open_day: number
  qty: number
  open_px: string
  open_fee: string
  open_tax: string
  cost: string
  mark?: string | null
  /** Time of the mark's source price, UTC unix microseconds. */
  mark_ts_us?: number | null
}

export type CashRow = {
  fund: string
  full_account: string
  ccy: string
  transfers: string
  flows: string
  cash: string
  orders: string
  margin: string
  recallable: string
}

export type PnlAnswer = {
  as_of_us: number
  trading_days: Record<string, number | null>
  rows: PnlRow[]
}

/**
 * Parameters of `pnl.account_detail` (kunlun-common `PnlAccountDetail`): the account, and only
 * this market and this currency when given.
 */
export type AccountDetailParams = {
  full_account: string
  market?: Market
  ccy?: string
}

export type PnlAccountDetailAnswer = {
  as_of_us: number
  trading_days: Record<string, number | null>
  account: PnlRow[]
  symbols: PnlRow[]
  lots: LotRow[]
  cash: CashRow[]
}

/**
 * State of one year of the A-share trading calendar: an applied version exists, the SSE notice
 * waits for the SZSE calendar, a version waits for an administrator, or no notice yet. The
 * literals of the calendar status are text on the wire, so a newer kunlun-quote may send others.
 */
export type CalendarYearState =
  | 'applied'
  | 'waiting_szse'
  | 'pending_admin'
  | 'missing'

/** One year of the calendar; the fields of the applied version are absent without one. */
export type CalendarYearStatus = {
  year: number
  state: CalendarYearState | string
  revision?: number
  /** `sse`, `import` or `file` */
  source?: string
  /** `auto` or the administrator */
  decided_by?: string
  applied_us?: number
  holiday_count?: number
  /** `szse_match`, `szse_mismatch`, `szse_unpublished`, `szse_unavailable` or `skipped` */
  cross_check?: string
  notice_title?: string
  /** `YYYY-MM-DD` */
  notice_date?: string
  replaced_source?: string
  /** Provisional closures (`YYYY-MM-DD`) of a year without an applied version */
  provisional?: string[]
}

/** A version waiting for an administrator's decision. */
export type CalendarPending = {
  year: number
  revision: number
  created_us: number
  /** For example `szse_mismatch` or `removes_dates` */
  reason: string
  cross_check: string
  /** Dates it adds to the applied version (every date for a new year) */
  added: string[]
  /** Dates it removes from the applied version */
  removed: string[]
  source_url: string
  notice_title: string
}

/** The latest crawl of the exchange sites. */
export type CalendarRun = {
  /** `monthly`, `december_daily`, `startup`, `manual` or `retry` */
  trigger: string
  started_us: number
  finished_us: number
  /** `ok`, `unchanged`, `failed`, `layout_changed` or `parse_failed` */
  outcome: string
  requests: number
  detail: string
}

/** The backoff after a failed crawl. */
export type CalendarRetry = { attempt: number; next_us: number }

/** An alert in force, for example `calendar.next_year.missing`. */
export type CalendarAlert = {
  event: string
  /** `info`, `warn` or `error` */
  level: string
  since_us: number
  detail: string
}

/** An emergency change in force: `closed` closes the day, otherwise it reopens a holiday. */
export type CalendarOverride = {
  id: number
  /** `YYYY-MM-DD` */
  date: string
  closed: boolean
  reason: string
  actor: string
  created_us: number
}

/** How the account service treats the orders of a market. */
export type RiskMode = 'off' | 'shadow' | 'enforce'
/** Where a limit or an inventory level comes from. */
export type SettingSource = 'default' | 'manager'
/** Unit of the quantities of a market's inventory levels. */
export type QtyUnit = 'shares' | 'base_units'

/**
 * The day's trading limit of a pool as given: a share of the baseline cash in basis points
 * (0–10000) or an amount (decimal string in units of the currency). Written with `mode`; read
 * with or without it.
 */
export type LimitInput =
  | { mode?: 'pct'; pct_bp: number; amount?: undefined }
  | { mode?: 'amount'; amount: string; pct_bp?: undefined }

/**
 * One inventory level as given: signed basis points of the absolute baseline position, or an
 * absolute signed quantity in the market's unit (shares, base-currency units).
 */
export type LevelBound =
  | { pct_bp: number; qty?: undefined }
  | { qty: number; pct_bp?: undefined }

/** One symbol's levels in `risk.set_levels`; a side left out keeps its default. */
export type LevelRow = {
  symbol: string
  lower?: LevelBound
  upper?: LevelBound
}

/** Deductions from and additions to the baseline cash of a pool (decimal strings). */
export type RiskAdjustments = { margin: string; funding_adj: string }

/** One limit pool (account × currency); amounts are decimal strings in currency units. */
export type RiskPoolView = {
  ccy: string
  /** Cash at the day's baseline; `null` before the baseline of the risk day. */
  base_cash?: string | null
  adjustments: RiskAdjustments
  limit_input: LimitInput
  /** The limit as an amount; `null` before the baseline. */
  limit?: string | null
  /** An amount above the effective baseline was cut to it. */
  clamped: boolean
  /** Use estimated from the position service; `null` when it did not answer. */
  used_est?: string | null
  source: SettingSource
  set_us?: number | null
  set_by?: UserRef | null
  /** Markets of the account whose orders use the pool. */
  markets: Market[]
}

/** The inventory levels of one symbol; quantities in the unit of the market. */
export type RiskLevelView = {
  symbol: string
  /** Position at the baseline; `null` before the baseline. */
  base_qty?: number | null
  /** Position now as the position service books it; `null` when it did not answer. */
  qty_now?: number | null
  lower_input: LevelBound
  lower?: number | null
  upper_input: LevelBound
  upper?: number | null
  source: SettingSource
  set_us?: number | null
  set_by?: UserRef | null
}

/** The inventory levels of one market of an account. */
export type RiskMarketView = {
  market: Market
  mode?: RiskMode | null
  /** The account service does not track the market; settings take effect once it does. */
  market_off: boolean
  qty_unit: QtyUnit
  levels: RiskLevelView[]
}

/** The risk settings of an account for the current risk day (`risk.get` and the writes). */
export type RiskView = {
  full_account: string
  fund_code: string
  /** Settings version (0: never set); a write names it (E4103 otherwise). */
  version: number
  /** Risk day `YYYY-MM-DD`; `null` before the first baseline. */
  day?: string | null
  /** Time of the day's baseline; `null` while it is pending. */
  synced_us?: number | null
  pools: RiskPoolView[]
  markets: RiskMarketView[]
}

/** Inventory levels of one market in a `risk.list` row. */
export type RiskMarketSummary = {
  market: Market
  market_off: boolean
  levels: number
  adjusted: number
}

/** One account in `risk.list`. */
export type RiskSummary = {
  full_account: string
  fund_code: string
  name: string
  version: number
  day?: string | null
  synced_us?: number | null
  pools: RiskPoolView[]
  markets: RiskMarketSummary[]
  last_change_us?: number | null
  last_change_by?: UserRef | null
}

export type RiskTargetKind = 'limit' | 'level'

/** `before` / `after` of a limit event. */
export type RiskLimitState = LimitInput & {
  limit?: string | null
  clamped?: boolean
  source: SettingSource
}

/** `before` / `after` of an inventory level event. */
export type RiskLevelState = {
  lower_input: LevelBound
  lower?: number | null
  upper_input: LevelBound
  upper?: number | null
  source: SettingSource
}

/** `base` of a limit event. */
export type RiskLimitBase = { base_cash: string; adjustments?: RiskAdjustments }
/** `base` of an inventory level event. */
export type RiskLevelBase = { base_qty: number }

/** One `risk_setting_event` row (`risk.history`, newest first). */
export type RiskEventRow = {
  event_id: number
  day: string
  full_account: string
  fund_code: string
  version: number
  /** `risk.set_limit`, `risk.set_levels`, `risk.reset` or `system.funding_adj`. */
  op: string
  target_kind: RiskTargetKind
  ccy?: string | null
  market?: Market | null
  symbol?: string | null
  target_key: string
  before?: RiskLimitState | RiskLevelState | null
  after: RiskLimitState | RiskLevelState
  base?: RiskLimitBase | RiskLevelBase | null
  reason?: string | null
  actor_user_id?: number | null
  /** `null` for kunlun-system. */
  actor_role?: Role | null
  actor_username?: string | null
  peer_ip?: string | null
  request_id: string
  created_us: number
  pending_replay: boolean
}

// ========== Tasks ==========

/** State of a task: `open` while an account works on it, `closed` once every account is final. */
export type TaskState = 'open' | 'closed' | 'removed'
/** Status of an account on a task; `achieved` and `missed` are final. */
export type TaskStatus = 'in_progress' | 'achieved' | 'missed'
/** Direction of a goal: at least (`≥`) or at most (`≤`). */
export type GoalCmp = 'gte' | 'lte'
/** Kind of a goal: quantity, market value, average cost. */
export type GoalKind = 'qty' | 'value' | 'avg_cost'
/** A field of a task's content, as a revision lists what it changed. */
export type TaskField =
  | 'market'
  | 'symbol'
  | 'symbol_name'
  | 'goals'
  | 'deadline'
  | 'note'
  | 'accounts'
/** What a revision did. */
export type RevisionOp = 'create' | 'update' | 'remove' | 'system'
/** Source of a mark price. */
export type MarkKind =
  | 'none'
  | 'last_trade'
  | 'manual'
  | 'prev_close'
  | 'close'
  | 'quote'
  | 'seed'

/**
 * One goal: a direction and a value. A quantity is an integer in the market's unit (shares for
 * A-shares), a market value a decimal string in the market's currency, an average cost a decimal
 * price string.
 */
export type TaskGoal<V> = { cmp: GoalCmp; value: V }

/** The goals of a task: one to three; a goal not set is left out. */
export type TaskGoals = {
  qty?: TaskGoal<number>
  value?: TaskGoal<string>
  avg_cost?: TaskGoal<string>
}

/** How one goal stands: `goal − current` (`null` without a current value) and whether it is met. */
export type GoalCheck<V> = { diff?: V | null; met: boolean }

/** How each goal stands; a goal not set is left out. */
export type GoalChecks = {
  qty?: GoalCheck<number>
  value?: GoalCheck<string>
  avg_cost?: GoalCheck<string>
}

/** What a task asks for, as every revision stores it. Days are `YYYY-MM-DD` (Asia/Shanghai). */
export type TaskContent = {
  market: Market
  symbol: string
  symbol_name?: string | null
  ccy: string
  goals: TaskGoals
  deadline: string
  note?: string | null
}

/** Accounts of a task per status (removed accounts are not counted). */
export type TaskCounts = {
  in_progress: number
  achieved: number
  missed: number
}

/** One daily judgement of an account: the close of the day before `day`, under revision `rev`. */
export type TaskEval = {
  day: string
  rev: number
  at_us: number
  basis?: string
  status: TaskStatus
  late?: boolean
  cost_exact: boolean
  qty: number
  value?: string | null
  avg_cost?: string | null
  mark?: string | null
  mark_kind?: MarkKind
  mark_ts_us?: number
  goals: GoalChecks
}

/** The position of an account when it was assigned; kept for reference, never judged. */
export type TaskBaseline = {
  at_us: number
  qty: number
  value?: string | null
  avg_cost?: string | null
  mark?: string | null
}

/** The position of an account now (`task.get` with `live`) against the current goals. */
export type TaskLive = {
  as_of_us: number
  qty: number
  value?: string | null
  avg_cost?: string | null
  mark?: string | null
  mark_kind?: MarkKind
  mark_ts_us?: number
  goals?: GoalChecks
}

/** One account of a task. */
export type TaskAssignmentView = {
  full_account: string
  account_name?: string
  status: TaskStatus
  assigned_rev: number
  status_rev: number
  /** Only evaluation days after this one judge the account. */
  judged_from: string
  assigned_us: number
  ended_us?: number | null
  removed?: boolean
  removed_rev?: number | null
  baseline?: TaskBaseline | null
  last_eval?: TaskEval | null
  live?: TaskLive | null
  /** Why `live` is missing although it was asked for (`position_unavailable`). */
  live_error?: string | null
}

/** The newest revision of a task. */
export type TaskRevisionInfo = {
  rev: number
  op: RevisionOp
  changed?: TaskField[]
  at_us: number
  by?: string | null
  reason?: string | null
}

/** A task with its accounts (`task.get` and the writes). */
export type TaskView = TaskContent & {
  task_id: number
  /** Current revision; a write names it (E4103 otherwise). */
  rev: number
  fund: string
  state: TaskState
  qty_unit: QtyUnit
  last_trading_day?: string | null
  created_us: number
  created_by: string
  updated_us: number
  updated_by?: string | null
  closed_us?: number | null
  last_revision: TaskRevisionInfo
  counts: TaskCounts
  accounts: TaskAssignmentView[]
  removed_accounts?: TaskAssignmentView[]
}

/** One task in `task.list`. */
export type TaskSummary = TaskContent & {
  task_id: number
  fund: string
  rev: number
  last_trading_day?: string | null
  /** Calendar days from today to the deadline (negative once it passed). */
  days_left: number
  state: TaskState
  counts: TaskCounts
  last_eval_day?: string | null
  created_by: string
  created_us: number
  updated_us: number
}

/** The full content of a task after a revision. */
export type TaskRevisionContent = TaskContent & {
  state: TaskState
  accounts: string[]
  added?: string[]
  removed?: string[]
}

/** One `task_revision` row (`task.history` with `kind` `revisions`, newest first). */
export type TaskRevisionRow = {
  task_id: number
  rev: number
  fund_code: string
  op: RevisionOp
  changed?: TaskField[]
  substantive?: boolean
  content: TaskRevisionContent
  reopened?: string[]
  reason?: string | null
  actor_user_id?: number | null
  /** `null` for kunlun-system. */
  actor_role?: Role | null
  actor_username?: string | null
  peer_ip?: string | null
  request_id?: string | null
  created_us: number
  pending_replay?: boolean
}

/** What a daily evaluation read (the position at the start of the day) and computed. */
export type TaskEvalFigures = {
  q_open: number
  prev_close?: string | null
  carry_qty: number
  carry_cost: string
  mark_kind?: MarkKind
  mark_ts_us?: number
  trading_day?: number | null
  fifo_rev?: number | null
  as_of_us: number
  qty: number
  value?: string | null
  avg_cost?: string | null
  goals: GoalChecks
}

/** One `task_eval` row (`task.history` with `kind` `evals`, newest day first). */
export type TaskEvalRow = {
  task_id: number
  full_account: string
  eval_day: string
  fund_code: string
  rev: number
  goals: TaskGoals
  deadline: string
  status_before: TaskStatus
  status_after: TaskStatus
  basis?: string
  close_day: string
  cost_exact: boolean
  late?: boolean
  figures: TaskEvalFigures
  run_id: string
  created_us: number
  pending_replay?: boolean
}

/** Why `task.changed` was pushed. */
export type TaskChangeCause = 'created' | 'updated' | 'removed' | 'evaluated'

/** Result of `calendar.status`: kunlun-quote's trading calendar status (K31). */
export type CalendarStatus = {
  market: string
  as_of_us: number
  enabled: boolean
  calendar_version: number
  sha256: string
  version_applied_us: number
  /** Last year, this year, next year and the years with a pending version, ascending */
  years: CalendarYearStatus[]
  pending: CalendarPending[]
  /** `null` before the first crawl since kunlun-quote started */
  last_run?: CalendarRun | null
  /** `null` when kunlun-quote does not crawl */
  next_run_us?: number | null
  retry?: CalendarRetry | null
  alerts: CalendarAlert[]
  overrides: CalendarOverride[]
  /** The next weekday closures (`YYYY-MM-DD`) from today on */
  upcoming_holidays: string[]
}

// ========== Quote fetch status ==========

/**
 * The schedule settings of kunlun-quote's A-share bar fetching (`[markets.cna.schedule]`).
 * Text values travel as text, so a newer kunlun-quote may send others.
 */
export type QuoteFetchSettings = {
  cycle_s: number
  bar_period_s: number
  settle_s: number
  min_interval_ms: number
  jitter_pct: number
  reserve_pct: number
  /** `stretch` or `reject` */
  overflow: string
  /** 0 = no limit */
  max_symbols: number
  request_timeout_ms: number
  /** 0 = no history fetch */
  history_bars: number
}

/** The round budget and the load. */
export type QuoteFetchCapacity = {
  /** `cycle_s × 1000 × (100 − reserve_pct) / 100` */
  budget_ms: number
  /** `budget_ms / min_interval_ms`: symbols one cycle fetches without stretching */
  symbols: number
  active: number
  effective_cycle_s: number
  first_queue: number
  history_pending: number
}

/** The running round. */
export type QuoteFetchRunning = {
  /** `regular`, `break_sweep` or `close_sweep` */
  kind: string
  /** Scheduled start, local `HH:MM:SS` */
  at: string
  started_us: number
  done: number
  total: number
  spacing_ms: number
  effective_cycle_s: number
  need_ms: number
  /** Largest delay of a slot so far */
  late_ms: number
}

/** The round after the running one. */
export type QuoteFetchNextRound = { kind: string; at: string; at_us: number }

/** A finished round of the current or the previous trading day. */
export type QuoteFetchRound = {
  /** `YYYYMMDD` */
  trading_day: number
  kind: string
  at: string
  started_us: number
  ended_us: number
  symbols: number
  spacing_ms: number
  effective_cycle_s: number
  /** Time its requests needed; divided by `capacity.budget_ms` it is the round's time use */
  need_ms: number
  max_late_ms: number
  ok: number
  unknown: number
  empty: number
  anomaly: number
  skipped: number
  fallback: number
  first: number
  overrun_skipped: number
  /** `done`, `deadline`, `sweep_due`, `holiday`, `calendar` or `day_end` */
  end: string
}

/** Requests the fallback took because the primary failed or was paused. */
export type QuoteFetchFallback = {
  primary_failed: number
  primary_paused: number
}

/** The day's counts since `since_us`. */
export type QuoteFetchToday = {
  /** The later of the day's start and kunlun-quote's start */
  since_us: number
  requests: number
  overruns: number
  stretched_s: number
  max_active: number
  capacity_high_us: number | null
  fallback: QuoteFetchFallback
}

/** A source's breaker. */
export type QuoteFetchBreaker = {
  /** `closed`, `open` or `half_open` */
  state: string
  until_us: number | null
  consecutive: number
  backoff_s: number
  trips: number
  last_reason: string | null
}

/** Durations of a source's requests: percentiles from the buckets, the longest. */
export type QuoteFetchLatency = {
  p50: number | null
  p95: number | null
  max: number | null
  /** `[upper bound in ms, requests]`; the last bound is `null` */
  buckets: [number | null, number][]
}

/** A source's requests of the day by outcome. */
export type QuoteFetchSourceDay = {
  ok: number
  unknown: number
  empty: number
  anomaly: number
  blocked: number
  trips: number
  latency_ms: QuoteFetchLatency
}

/** A bar source. */
export type QuoteFetchSource = {
  /** `tencent`, `eastmoney`, `sina`, `file`, … */
  name: string
  /** `primary` or `fallback` */
  role: string
  /** Rank in the chain: 0 the primary, then the fallbacks in order (may be absent) */
  rank?: number
  serving: boolean
  breaker: QuoteFetchBreaker
  clock_skew_ms: number | null
  today: QuoteFetchSourceDay
}

/** A symbol's requests of the day (`failed` = `anomaly` and `blocked`). */
export type QuoteFetchSymbolDay = {
  fetches: number
  ok: number
  failed: number
  avg_ms: number | null
  max_ms: number
}

/** One of a symbol's newest requests. */
export type QuoteFetchRecent = {
  t_us: number
  /** `first`, `round`, `sweep`, `probe` or `history` */
  job: string
  source: string
  /** `ok`, `unknown`, `empty`, `anomaly` or `blocked` */
  outcome: string
  ms: number
  late_ms: number | null
  /** For an answer with bars: its time minus the end of the newest complete bar */
  bar_lag_s: number | null
}

/** A symbol active since kunlun-quote started, with why it is fetched. */
export type QuoteFetchSymbol = {
  symbol: string
  /** `sse` or `szse` */
  exchange: string
  active: boolean
  /** Place in the round order (1 first); `null` when inactive */
  tier: number | null
  /** Subscriber names, sorted (`order-cna`, `position`, `gateway`, …) */
  subscribers: string[]
  watchlist: boolean
  lingering_until_us: number | null
  unknown: boolean
  empty_streak: number
  /** `off`, `unchecked`, `due`, `running` or `done` */
  history: string
  last_fetch_us: number | null
  last_success_us: number | null
  /** An outcome, or `-` before the first fetch */
  last_outcome: string
  /** A source name, or `-` */
  last_source: string
  next_fetch_us: number | null
  /** The next fetch is a projection beyond the running round */
  next_fetch_estimated: boolean
  /** End of the newest bar held (a forming bar ends in the future) */
  newest_bar_us: number | null
  fresh_until_us: number | null
  today: QuoteFetchSymbolDay
  /** The newest requests (at most 10), oldest first */
  recent: QuoteFetchRecent[]
}

/**
 * The after-close revision: the day's bars of Shanghai-listed symbols corrected from the SSE's own
 * 5-minute bars. Text values travel as text.
 */
export type QuoteFetchRevise = {
  enabled: boolean
  /** `sse` */
  source: string
  /** Local start time on trading days, `HH:MM` */
  at: string
  /** `YYYYMMDD` of the counts; `null` before the first run */
  day: number | null
  /** `off`, `idle`, `running`, `waiting`, `done` or `failed` (`done` and `failed` of today) */
  state: string
  /** Symbols with bars of the day */
  symbols: number
  /** Those the source serves (Shanghai-listed) */
  served: number
  /** Bars corrected with other values */
  changed: number
  /** Bars with the same values, marked as the exchange's */
  relabeled: number
  inserted: number
  /** Symbols whose last request failed */
  failed: number
  attempts: number
  finished_us: number | null
}

/** Result of `quote.fetch_status`: kunlun-quote's A-share bar fetching (K31). */
export type QuoteFetchStatus = {
  market: string
  as_of_us: number
  /** `YYYYMMDD`, local date */
  trading_day: number
  /** `open`, `break`, `closed`, `non_trading` or `unknown` */
  state: string
  settings: QuoteFetchSettings
  capacity: QuoteFetchCapacity
  round: QuoteFetchRunning | null
  next_round: QuoteFetchNextRound | null
  /** Finished rounds of the current and the previous trading day, oldest first */
  rounds: QuoteFetchRound[]
  today: QuoteFetchToday
  /** The primary, then the fallback */
  sources: QuoteFetchSource[]
  /** By symbol */
  symbols: QuoteFetchSymbol[]
  /** The after-close revision; absent or `null` from a kunlun-quote without it */
  revise?: QuoteFetchRevise | null
}

// ========== Instrument master ==========

/** State of one day of the instrument master. */
export type InstrumentDayStatus = 'pending' | 'ready' | 'failed' | 'non_trading'
/** Which version of a day is published: before the open, confirmed after the opening auction, or fetched by hand. */
export type InstrumentPhase = 'preopen' | 'confirmed' | 'manual'
/** Outcome of an `instrument.list` page. */
export type InstrumentsResult =
  | 'ok'
  | 'unavailable'
  | 'not_found'
  | 'changed'
  | 'invalid'
  | 'rate_limited'

/** The header of one day of the instrument master (`instrument.days`). */
export type InstrumentDay = {
  /** `YYYYMMDD` (Asia/Shanghai) */
  trading_day: number
  status: InstrumentDayStatus
  /** Revision of the published rows; 0 while none */
  rev: number
  phase?: InstrumentPhase | null
  rows: number
  /** Rows per board name (`sse_main`, `star`, `szse_main`, `chinext`, `bse`) */
  board_counts?: Record<string, number>
  digest?: string | null
  /** Source of the published rows (`eastmoney`, `sina`, `file`) */
  source?: string | null
  /** Rows whose limits kunlun computed before the open */
  limit_computed?: number
  /** Differences the confirmation found against the version it replaced */
  mismatch?: number
  /** Rows whose name has a character outside GB2312 */
  name_outside_gb2312?: number
  attempts?: number
  last_error?: string | null
  started_us?: number | null
  published_us?: number | null
  updated_us: number
}

/** Result of `instrument.days`: the stored days, newest first. */
export type InstrumentDaysView = {
  /** The largest stored day; 0 when none */
  latest_day: number
  latest_status?: InstrumentDayStatus | null
  days: InstrumentDay[]
}

/**
 * One instrument of `instrument.list`: codes and flag bits as numbers, prices as decimal strings
 * (absent limits mean no price limit that day).
 */
export type InstrumentView = {
  symbol: string
  /** 1 SSE, 2 SZSE, 3 BSE */
  exchange: number
  /** 1 `sse_main`, 2 `star`, 3 `szse_main`, 4 `chinext`, 5 `bse` */
  board: number
  /** Exchange short name, exactly as the exchange gives it */
  name: string
  /** 1 normal, 2 suspended, 3 pending */
  status: number
  /** Flag bits */
  flags: number
  prev_close?: string | null
  limit_up?: string | null
  limit_down?: string | null
  /** 1 computed before the open, 2 the source's values */
  limit_source: number
  limit_pct?: number | null
  /** Smallest order in shares */
  min_qty: number
  /** Step above the smallest order in shares */
  qty_step: number
  /** `YYYYMMDD` */
  list_date?: number | null
  total_shares?: number | null
  float_shares?: number | null
  industry?: string | null
}

/** Result of `instrument.list`: one page of the rows of one day, in code order. */
export type InstrumentListView = {
  result: InstrumentsResult
  trading_day: number
  /** The day's current revision */
  rev: number
  phase?: InstrumentPhase | null
  /** Rows of the revision */
  total: number
  px_scale: number
  published_us: number
  latest_day: number
  latest_status?: InstrumentDayStatus | null
  items: InstrumentView[]
  next_cursor?: string | null
  has_more: boolean
}

/** Category of a system announcement: the thousands digit of its code (`other` for a newer one). */
export type AnnouncementCategory =
  | 'maintenance'
  | 'service'
  | 'market'
  | 'trading'
  | 'release'
  | 'general'
  | 'other'

/** Severity of a system announcement; `other` (a newer one) is presented like `warning`. */
export type AnnouncementSeverity = 'info' | 'warning' | 'critical' | 'other'

/** Who gets a system announcement: the trading clients, the manager-app, or both. */
export type AnnouncementAudience = 'clients' | 'managers' | 'all'

/** Where a system announcement stands (`announcement.list`). */
export type AnnouncementState = 'scheduled' | 'active' | 'ended' | 'expired'

/** What `announcement.list` answers: one state, `current` (scheduled or active) or `all`. */
export type AnnouncementListState = 'all' | 'current' | AnnouncementState

/** Rendered texts by language tag; either may be absent. */
export type AnnouncementTexts = { 'zh-CN'?: string | null; en?: string | null }

/** Time rule of a system announcement: one window (none for an instant one) or one a day. */
export type AnnouncementSchedule =
  | { kind: 'once'; start_us: number; end_us?: number | null }
  | {
      kind: 'daily'
      /** Local start `HH:MM` */
      at: string
      /** Minutes of each window; 0 for an instant announcement every day */
      minutes: number
      /** First local date `YYYY-MM-DD` */
      from: string
      /** Last local date `YYYY-MM-DD` */
      to: string
      days: 'all' | 'weekdays'
    }

/** One window of a system announcement. */
export type AnnouncementWindow = {
  start_us: number
  /** Absent for an instant announcement */
  end_us?: number | null
  /** Local date of a daily occurrence */
  occ?: string | null
}

/** One system announcement of `announcement.list` (newest first). */
export type AnnouncementView = {
  id: number
  /** 1 at creation, one more for an end */
  rev: number
  state: AnnouncementState
  /** Instant: sent once at its start, never held in a window */
  flash: boolean
  /** `1001`, shown as `A1001` */
  code: number
  slug: string
  category: AnnouncementCategory
  severity: AnnouncementSeverity
  audience: AnnouncementAudience
  params?: Record<string, string>
  texts?: AnnouncementTexts
  schedule: AnnouncementSchedule
  /** The window now, else the next one, else the last one */
  window?: AnnouncementWindow | null
  /** Ends when the system service restarts */
  until_restart?: boolean
  created_us: number
  /** `host:<operator>` */
  created_by: string
  ended_us?: number | null
  /** The operator's reason, or `restart` */
  end_reason?: string | null
  ended_by?: string | null
}

/**
 * The `announcement` event: a system announcement for the manager-app opened its window, was sent
 * as an instant one, or ended early (`ended`). Keyed by `(id, occ)`; a higher `rev` replaces.
 * Natural expiry sends nothing: `end_ms` says when it is over.
 */
export type AnnouncementEvent = {
  id: number
  rev: number
  occ?: string | null
  state: 'active' | 'ended'
  flash: boolean
  code: number
  slug: string
  cat: AnnouncementCategory
  sev: AnnouncementSeverity
  audience: AnnouncementAudience
  /** UTC milliseconds */
  start_ms?: number | null
  /** UTC milliseconds; absent for an instant announcement */
  end_ms?: number | null
  texts?: AnnouncementTexts
}

export type SessionInfo = {
  session_id: number
  user: UserView
  server_time_us: number
  store_mode: StoreMode
  protocol_version: number
}

/** The server's error JSON (`ManagerError`). */
export type ManagerError = {
  code: number
  slug: string
  retriable: boolean
  reason?: string | null
  retry_after_ms?: number | null
  request_id?: string | null
  in_doubt?: InDoubtRef | null
  since_us?: number | null
  message?: string | null
}

/**
 * Error of a command (`kunlun_manager_client::Error` and the shell's own kinds). A sign-in
 * refused before it was sent carries the fields of its case: `connection_invalid` (`file`,
 * `key`), `ca_missing` (`tried`), `ca_unusable` (`path`, `reason`), `ca_expired` (`path`,
 * `not_after`); a `tls` error of a sign-in carries `cooldown_until_ms`, the end of the wait
 * before the next one.
 */
export type AppError = {
  kind: string
  message: string
  retriable: boolean
  code?: number | null
  request_id?: string | null
  error?: ManagerError | null
  file?: string | null
  key?: string | null
  tried?: string[]
  path?: string
  reason?: string
  not_after?: string
  cooldown_until_ms?: number
}

/** The settled answer of a call. */
export type Answer<T = unknown> = {
  result: T
  replayed: boolean
  request_id?: string | null
  attempts: number
}

export type EntryState =
  | 'retrying'
  | 'in_doubt'
  | 'done'
  | 'failed'
  | 'timed_out'

export type QueueEntry = {
  request_id: string
  op: string
  target: string
  state: EntryState
  attempt: number
  next_at_ms?: number | null
  reason?: string | null
  created_at_ms: number
  deadline_ms: number
  last_error?: ManagerError | null
  in_doubt?: InDoubtRef | null
  stoppable: boolean
  resumable: boolean
  call?: unknown
}

export type QueueSnapshot = {
  version: number
  saved_at_ms: number
  entries: QueueEntry[]
}

export type QueueChange = {
  entry: QueueEntry
  removed: boolean
  result?: unknown
  replayed: boolean
}

export type StoreModeEvent = {
  mode: StoreMode
  since_us: number
  reason?: StoreUnavailableReason | null
  data_mode?: DataStoreMode | null
  data_restarts: number
  launcher_gave_up: boolean
}

export type TransferStateEvent = {
  txn_uid: string
  kind: TransferKind
  fund_code: string
  full_account?: string | null
  state: TransferState
  event_kind: LedgerEventKind
  generation?: number | null
  applied_amount_minor?: number | null
  applied_qty?: number | null
  cut_amount_minor?: number | null
  cut_qty?: number | null
  reason_code?: string | null
  request_id?: string | null
}

/** An event kunlun-system pushed (`0xB1`), tagged by `event`. */
export type ServerEvent = { seq: number; ts_us: number } & (
  | ({ event: 'store.mode' } & StoreModeEvent)
  | {
      event: 'account.emergency'
      full_account: string
      state: 'pending' | 'persisted'
      generation: number
      record_uid: string
    }
  | ({ event: 'transfer.state' } & TransferStateEvent)
  | {
      event: 'directory.published'
      generation: number
      reason: PublishReason
      published_us: number
      account_count: number
    }
  | { event: 'session.revoked'; reason: string }
  | {
      event: 'risk.changed'
      full_account: string
      day: string
      version: number
    }
  | {
      event: 'task.changed'
      /** 0 for the daily evaluation of the fund's tasks. */
      task_id: number
      fund: string
      rev: number
      cause: TaskChangeCause
      eval_day?: string | null
    }
  | ({ event: 'announcement' } & AnnouncementEvent)
  /** An event the shell's protocol version does not know; the window skips it. */
  | { event: 'Unknown' }
)

export type ConnState =
  | { kind: 'online'; session_id: number }
  | { kind: 'reconnecting' }
  | { kind: 'login_required' }
  | { kind: 'closed' }

export type DisconnectReason = { kind: string; detail?: string }

/** One item of the client's event stream, tagged by `kind`. */
export type ManagerEvent =
  | { kind: 'logged_in'; session: SessionInfo; resumed: boolean }
  | { kind: 'disconnected'; reason: DisconnectReason }
  | {
      kind: 'reconnecting'
      attempt: number
      delay_ms: number
      last_error?: AppError | null
    }
  | { kind: 'login_required'; error: AppError }
  | { kind: 'closed'; error?: AppError | null }
  | { kind: 'server'; event: ServerEvent }
  | { kind: 'queue'; change: QueueChange }

/** What the shell pushes to the window. */
export type Push =
  | { type: 'event'; event: ManagerEvent }
  | { type: 'queue'; snapshot: QueueSnapshot; json: string }

export type RetryPolicy = {
  initial_ms: number
  cap_ms: number
  max_ms: number
  queue: number
  jitter: number
}

export type Lang = 'en' | 'zh-CN'

/** Where the connection settings came from. */
export type ConnectionOrigin = 'argument' | 'exe_dir' | 'defaults'

/** Where one connection value came from. */
export type KeySource = 'env' | 'file' | 'default'

/** A connection setting that cannot be used. */
export type ConnectionError = {
  /** The connection file; `null` when the value came from the process environment. */
  file?: string | null
  /** The key; `null` when the file itself cannot be read or parsed. */
  key?: string | null
  message: string
}

/** Why the CA certificate cannot be used. */
export type CaProblem =
  | { kind: 'ca_missing'; tried: string[] }
  | { kind: 'ca_unusable'; path: string; reason: string }
  | { kind: 'ca_expired'; path: string; not_after: string }

/** The CA certificate a sign-in through the gateway uses. */
export type CaInfo = {
  path: string
  subject: string
  /** RFC 3339 in UTC. */
  not_after: string
  /** Whether it ends within 14 days. */
  expiring: boolean
}

/** Settings read by the shell at start. */
export type AppConfig = {
  version: string
  env_file: string
  env_origin: 'argument' | 'env_var' | 'exe_dir' | 'app_data' | 'working_dir'
  env_loaded: boolean
  connection_file?: string | null
  connection_origin: ConnectionOrigin
  connection_sources: {
    gateway_addr: KeySource
    gateway_backup_ports: KeySource
    tls_ca: KeySource
    direct_addr: KeySource
  }
  gateway_addr: string
  gateway_backup_ports: number[]
  /** When set, every sign-in connects directly to kunlun-system. */
  direct_addr?: string | null
  ca_candidates: string[]
  ca_path_used?: string | null
  ca_subject?: string | null
  /** RFC 3339 in UTC. */
  ca_not_after?: string | null
  ca_expiring: boolean
  /** The CA problem found at start; sign-in checks the CA again. */
  ca_problem?: CaProblem | null
  /** Settings that cannot be used: no sign-in is possible. */
  connection_error?: ConnectionError | null
  default_user: string
  lang: Lang
  tz: string
  retry: RetryPolicy
  log_file?: string | null
  notes: string[]
}

export type LoginView = {
  session: SessionInfo
  store_mode?: StoreModeEvent | null
  conn: ConnState
  endpoint: string
  /** The CA certificate of the sign-in; `null` for a direct connection. */
  ca?: CaInfo | null
  queue_key: string
}

/** What the sign-in form sends; where to connect comes from the connection settings. */
export type LoginArgs = {
  username: string
  password: string
}
