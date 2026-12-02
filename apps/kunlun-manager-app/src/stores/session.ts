/**
 * The window's view of the session: settings from the shell, the signed-in user, the connection
 * state, kunlun-system's store mode and the retry queue. Pushes from the shell update it
 * (`handlePush`); the queue's JSON text is kept in local storage on every change. The system
 * announcements in force are read whenever a session comes online (sign-in, a reloaded window, a
 * reconnection) and forgotten at sign-out (`stores/announcements.ts`).
 */
import { type QueryClient } from '@tanstack/react-query'
import { toast } from 'sonner'
import { create } from 'zustand'
import { getLang, isMessageKey, tr } from '@/i18n/translate'
import {
  clearAnnouncements,
  loadCurrentAnnouncements,
  onAnnouncementEvent,
} from '@/stores/announcements'
import { codeEntry, errorLine, reasonText } from '@/lib/errors'
import { browserStore, saveQueue } from '@/lib/queue-persist'
import type {
  AppConfig,
  ConnState,
  LoginView,
  ManagerEvent,
  Push,
  QueueSnapshot,
  ServerEvent,
  SessionInfo,
  StoreModeEvent,
  TransferStateEvent,
} from '@/lib/types'

type Reconnect = { attempt: number; delay_ms: number; at_ms: number }

type SessionState = {
  config: AppConfig | null
  login: LoginView | null
  conn: ConnState | null
  reconnect: Reconnect | null
  storeMode: StoreModeEvent | null
  queue: QueueSnapshot
  closedReason: string | null
  setConfig: (c: AppConfig | null) => void
  setLogin: (v: LoginView) => void
  setSession: (s: SessionInfo) => void
  clear: (reason?: string | null) => void
}

const EMPTY_QUEUE: QueueSnapshot = { version: 1, saved_at_ms: 0, entries: [] }

export const useSession = create<SessionState>()((set) => ({
  config: null,
  login: null,
  conn: null,
  reconnect: null,
  storeMode: null,
  queue: EMPTY_QUEUE,
  closedReason: null,
  setConfig: (config) => set({ config }),
  setLogin: (login) =>
    set({
      login,
      conn: login.conn,
      reconnect: null,
      closedReason: null,
      storeMode:
        login.store_mode ??
        ({
          mode: login.session.store_mode,
          since_us: login.session.server_time_us,
          data_restarts: 0,
          launcher_gave_up: false,
        } satisfies StoreModeEvent),
    }),
  setSession: (session) =>
    set((s) => (s.login ? { login: { ...s.login, session } } : {})),
  clear: (reason = null) =>
    set({
      login: null,
      conn: null,
      reconnect: null,
      storeMode: null,
      queue: EMPTY_QUEUE,
      closedReason: reason,
    }),
}))

/**
 * Id of the session while it is online and may read (a user who must change the password first
 * reads nothing), else `null`.
 */
function readingSessionId(s: SessionState): number | null {
  return s.login &&
    s.conn?.kind === 'online' &&
    !s.login.session.user.must_change_password
    ? s.conn.session_id
    : null
}

useSession.subscribe((s, prev) => {
  if (!s.login) {
    if (prev.login) clearAnnouncements()
    return
  }
  const id = readingSessionId(s)
  if (id !== null && id !== readingSessionId(prev)) {
    void loadCurrentAnnouncements()
  }
})

/** The signed-in user's role, if any. */
export function currentRole() {
  return useSession.getState().login?.session.user.role ?? null
}

/** Request ids whose caller (a form) still waits for the answer in this window. */
const liveRequests = new Set<string>()

export function markLive(requestId: string): void {
  liveRequests.add(requestId)
}

export function unmarkLive(requestId: string): void {
  liveRequests.delete(requestId)
}

let queryClient: QueryClient | null = null

/** Registers the query cache that pushes refresh. */
export function setQueryClient(qc: QueryClient): void {
  queryClient = qc
}

/** Marks every query whose operation starts with one of `prefixes` as stale. */
export function invalidateOps(...prefixes: string[]): void {
  void queryClient?.invalidateQueries({
    predicate: (q) => {
      const op = q.queryKey[0]
      return typeof op === 'string' && prefixes.some((p) => op.startsWith(p))
    },
  })
}

function opLabel(op: string): string {
  const key = `op.${op}`
  return isMessageKey(key) ? tr(key) : op
}

function onTransferState(e: TransferStateEvent): void {
  invalidateOps('transfer.', 'bank.', 'ledger.', 'pnl.')
  const state = tr(`transfers.state.${e.state}` as const)
  const txn = e.txn_uid.slice(-8)
  if (
    e.kind === 'recall' &&
    (e.state === 'partial' || e.state === 'rejected')
  ) {
    toast.warning(
      tr('transfers.recallShort', {
        txn,
        account: e.full_account ?? '',
        state,
        reason: reasonText(e.reason_code, getLang()) ?? '—',
      }),
      { description: `E5102 ${codeEntry(5102)?.[getLang()] ?? ''}` }
    )
  } else if (e.state !== 'pending' && e.state !== 'requested') {
    toast.info(tr('transfers.stateChanged', { txn, state }))
  }
}

function onServerEvent(ev: ServerEvent): void {
  switch (ev.event) {
    case 'store.mode': {
      const { seq: _seq, ts_us: _ts, event: _e, ...mode } = ev
      useSession.setState({ storeMode: mode as StoreModeEvent })
      invalidateOps('store.', 'directory.')
      break
    }
    case 'account.emergency':
      invalidateOps('account.', 'store.', 'directory.')
      if (ev.state === 'persisted') {
        toast.success(
          tr('accounts.emergencyPersisted', { account: ev.full_account })
        )
      }
      break
    case 'transfer.state':
      onTransferState(ev)
      break
    case 'directory.published':
      invalidateOps(
        'directory.',
        'account.',
        'transfer.',
        'bank.',
        'risk.',
        'task.'
      )
      break
    case 'risk.changed':
      invalidateOps('risk.')
      break
    case 'task.changed':
      invalidateOps('task.')
      break
    case 'announcement':
      onAnnouncementEvent(ev)
      invalidateOps('announcement.')
      break
    default:
      break
  }
}

function onEvent(ev: ManagerEvent): void {
  switch (ev.kind) {
    case 'logged_in':
      useSession.setState((s) => ({
        conn: { kind: 'online', session_id: ev.session.session_id },
        reconnect: null,
        login: s.login ? { ...s.login, session: ev.session } : s.login,
      }))
      if (ev.resumed) invalidateOps('')
      break
    case 'disconnected':
      if (ev.reason.kind !== 'client_closed') {
        useSession.setState({ conn: { kind: 'reconnecting' } })
      }
      break
    case 'reconnecting':
      useSession.setState({
        conn: { kind: 'reconnecting' },
        reconnect: {
          attempt: ev.attempt,
          delay_ms: ev.delay_ms,
          at_ms: Date.now(),
        },
      })
      break
    case 'login_required':
      useSession.setState({ conn: { kind: 'login_required' }, reconnect: null })
      break
    case 'closed':
      useSession.setState({
        conn: { kind: 'closed' },
        reconnect: null,
        closedReason: ev.error ? errorLine(ev.error, getLang()) : null,
      })
      break
    case 'server':
      onServerEvent(ev.event)
      break
    case 'queue': {
      const { entry, removed, replayed } = ev.change
      if (!removed || liveRequests.has(entry.request_id)) break
      if (entry.state === 'done') {
        toast.success(tr('pending.doneToast', { op: opLabel(entry.op) }), {
          description: replayed
            ? tr('common.replayed')
            : entry.target || undefined,
        })
        invalidateOps('')
      } else if (entry.state === 'failed') {
        // The final refusal goes to the caller that is gone; the entry keeps the reason of its
        // last unsettled attempt (or `stopped` / `queue_full`) and its target.
        toast.error(tr('pending.failedToast', { op: opLabel(entry.op) }), {
          description:
            [entry.target, reasonText(entry.reason, getLang())]
              .filter(Boolean)
              .join(' · ') || undefined,
        })
      }
      break
    }
  }
}

/** Applies one push from the shell. */
export function handlePush(p: Push): void {
  if (p.type === 'queue') {
    useSession.setState({ queue: p.snapshot })
    const key = useSession.getState().login?.queue_key
    const store = browserStore()
    if (key && store) saveQueue(store, key, p.json)
    return
  }
  onEvent(p.event)
}
