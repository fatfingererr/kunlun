/**
 * Calls into the Tauri shell. Every network operation runs in the shell's Rust code
 * (`kunlun-manager-client`); the window only sends commands and receives pushes.
 */
import { Channel, invoke, isTauri } from '@tauri-apps/api/core'
import type {
  Answer,
  AppConfig,
  AppError,
  LoginArgs,
  LoginView,
  Push,
  QueueSnapshot,
  SessionInfo,
} from './types'

/** Whether the window runs inside the Tauri shell (not in a plain browser). */
export function inShell(): boolean {
  return isTauri()
}

/** Turns anything a command threw into an [`AppError`]. */
export function toAppError(e: unknown): AppError {
  if (e && typeof e === 'object' && 'kind' in e && 'message' in e) {
    return e as AppError
  }
  if (typeof e === 'string') {
    return { kind: 'shell', message: e, retriable: false }
  }
  if (e instanceof Error) {
    return { kind: 'shell', message: e.message, retriable: false }
  }
  return { kind: 'shell', message: String(e), retriable: false }
}

async function call<T>(
  cmd: string,
  args?: Record<string, unknown>
): Promise<T> {
  if (!inShell()) {
    throw {
      kind: 'no_shell',
      message: 'The window runs outside the Kunlun Manager app.',
      retriable: false,
    } satisfies AppError
  }
  try {
    return await invoke<T>(cmd, args)
  } catch (e) {
    throw toAppError(e)
  }
}

export const ipc = {
  appInfo: () => call<AppConfig>('app_info'),
  login: (args: LoginArgs, onPush: (p: Push) => void) => {
    const ch = new Channel<Push>()
    ch.onmessage = onPush
    return call<LoginView>('session_login', { args, onEvent: ch })
  },
  attach: (onPush: (p: Push) => void) => {
    const ch = new Channel<Push>()
    ch.onmessage = onPush
    return call<LoginView | null>('session_attach', { onEvent: ch })
  },
  relogin: (password: string) =>
    call<SessionInfo>('session_relogin', { password }),
  logout: () => call<void>('session_logout'),
  close: () => call<void>('session_close'),
  call: <T>(op: string, params: unknown, requestId?: string) =>
    call<Answer<T>>('manager_call', {
      op,
      params: params ?? {},
      requestId: requestId ?? null,
    }),
  queueSnapshot: () => call<QueueSnapshot>('queue_snapshot'),
  queueRestore: (json: string) => call<number>('queue_restore', { json }),
  queueStop: (requestId: string) => call<void>('queue_stop', { requestId }),
  queueDiscard: (requestId: string) =>
    call<void>('queue_discard', { requestId }),
  queueResubmit: <T>(requestId: string) =>
    call<Answer<T>>('queue_resubmit', { requestId }),
  log: (level: 'info' | 'warn' | 'error', message: string) =>
    call<void>('log_write', { level, message }).catch(() => undefined),
  logTail: (lines: number) =>
    call<{ path?: string | null; lines: string[] }>('log_tail', { lines }),
  setWindowTitle: (title: string) =>
    call<void>('window_set_title', { title }).catch(() => undefined),
}

/** A new idempotency key: 32 hexadecimal digits (the format the SDK uses). */
export function newRequestId(): string {
  const bytes = new Uint8Array(16)
  crypto.getRandomValues(bytes)
  return Array.from(bytes, (b) => b.toString(16).padStart(2, '0')).join('')
}
