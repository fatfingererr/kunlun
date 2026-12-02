import { afterEach, describe, expect, it } from 'vitest'
import { translate, type MessageKey, type Vars } from '@/i18n/translate'
import {
  canSubmit,
  caExpiringText,
  caProblemOf,
  caProblemText,
  cooldownSeconds,
  cooldownUntil,
  loginArgs,
  signInErrorText,
} from './sign-in'
import { getDisplayTz, setDisplayTz } from './time'
import type { AppConfig, AppError, Lang } from './types'

const t =
  (lang: Lang) =>
  (key: MessageKey, vars?: Vars): string =>
    translate(lang, key, vars)

const config: AppConfig = {
  version: '0.0.5',
  env_file: 'C:\\App\\.env',
  env_origin: 'exe_dir',
  env_loaded: true,
  connection_file: 'C:\\App\\connection.env',
  connection_origin: 'exe_dir',
  connection_sources: {
    gateway_addr: 'file',
    gateway_backup_ports: 'default',
    tls_ca: 'file',
    direct_addr: 'default',
  },
  gateway_addr: 'gw.example.com:8888',
  gateway_backup_ports: [8889, 8890],
  direct_addr: null,
  ca_candidates: ['C:\\App\\certs\\ca.pem', 'C:\\App\\ca.pem'],
  ca_path_used: 'C:\\App\\certs\\ca.pem',
  ca_subject: 'CN=kunlun gateway CA',
  ca_not_after: '2027-01-31T15:59:59Z',
  ca_expiring: false,
  ca_problem: null,
  connection_error: null,
  default_user: 'mgr01',
  lang: 'en',
  tz: 'Asia/Shanghai',
  retry: {
    initial_ms: 1000,
    cap_ms: 15000,
    max_ms: 600000,
    queue: 20,
    jitter: 0.2,
  },
  log_file: 'C:\\App\\logs\\kunlun-manager-app.log',
  notes: [],
}

const err = (e: Partial<AppError> & { kind: string }): AppError => ({
  message: 'shell message',
  retriable: false,
  ...e,
})

const tz = getDisplayTz()
afterEach(() => setDisplayTz(tz))

describe('the sign-in form', () => {
  it('sends the username and the password only', () => {
    const args = loginArgs('  mgr01 ', ' pw with spaces ')
    expect(args).toEqual({ username: 'mgr01', password: ' pw with spaces ' })
    expect(Object.keys(args).sort()).toEqual(['password', 'username'])
  })

  it('can be sent with a username, a password, usable settings and no wait', () => {
    const base = {
      shell: true,
      busy: false,
      username: 'mgr01',
      password: 'x',
      connectionError: null,
      cooldownLeft: 0,
    }
    expect(canSubmit(base)).toBe(true)
    expect(canSubmit({ ...base, username: '  ' })).toBe(false)
    expect(canSubmit({ ...base, password: '' })).toBe(false)
    expect(canSubmit({ ...base, busy: true })).toBe(false)
    expect(canSubmit({ ...base, shell: false })).toBe(false)
    expect(canSubmit({ ...base, cooldownLeft: 3 })).toBe(false)
    expect(
      canSubmit({
        ...base,
        connectionError: {
          file: 'f',
          key: 'KUNLUN_GATEWAY_ADDR',
          message: 'm',
        },
      })
    ).toBe(false)
  })

  it('counts the wait after a TLS error down in whole seconds', () => {
    expect(cooldownUntil(err({ kind: 'tls', cooldown_until_ms: 50_000 }))).toBe(
      50_000
    )
    expect(cooldownUntil(err({ kind: 'io' }))).toBeNull()
    expect(cooldownUntil(null)).toBeNull()
    expect(cooldownSeconds(50_000, 30_000)).toBe(20)
    expect(cooldownSeconds(50_000, 30_001)).toBe(20)
    expect(cooldownSeconds(50_000, 49_001)).toBe(1)
    expect(cooldownSeconds(50_000, 50_000)).toBe(0)
    expect(cooldownSeconds(50_000, 60_000)).toBe(0)
    expect(cooldownSeconds(null, 1)).toBe(0)
  })
})

describe('connection problems', () => {
  it('name the file and the key of settings that cannot be used', () => {
    const p = signInErrorText(
      err({
        kind: 'connection_invalid',
        file: 'C:\\App\\connection.env',
        key: 'KUNLUN_GATEWAY_ADDR',
      }),
      config,
      'zh-CN',
      t('zh-CN')
    )
    expect(p?.text).toBe(
      '连接设置无效（C:\\App\\connection.env：KUNLUN_GATEWAY_ADDR）。请联系管理员重新安装。'
    )
    expect(p?.log).toBe(true)
    const env = signInErrorText(
      err({ kind: 'connection_invalid', file: null, key: 'KUNLUN_TLS_CA' }),
      config,
      'en',
      t('en')
    )
    expect(env?.text).toContain('(environment variable KUNLUN_TLS_CA)')
  })

  it('explain each CA problem with the administrator to contact', () => {
    const missing = signInErrorText(
      err({
        kind: 'ca_missing',
        tried: ['C:\\App\\certs\\ca.pem', 'C:\\App\\ca.pem'],
      }),
      config,
      'zh-CN',
      t('zh-CN')
    )
    expect(missing).toEqual({
      text: '无法登录：目录下找不到连接服务器所需的证书文件 (ca.pem)',
      log: false,
    })
    const unusable = signInErrorText(
      err({
        kind: 'ca_unusable',
        path: 'C:\\App\\ca.pem',
        reason: 'the file contains a private key',
      }),
      config,
      'en',
      t('en')
    )
    expect(unusable?.text).toBe(
      'The CA certificate file cannot be used (C:\\App\\ca.pem): the file contains a private key. Contact your administrator.'
    )
    setDisplayTz('Asia/Shanghai')
    const expired = signInErrorText(
      err({
        kind: 'ca_expired',
        path: 'C:\\App\\ca.pem',
        not_after: '2027-01-31T15:59:59Z',
      }),
      config,
      'zh-CN',
      t('zh-CN')
    )
    expect(expired?.text).toBe(
      'CA 证书已于 2027-01-31 23:59:59 过期，无法连接服务器。请联系管理员索取新的证书。'
    )
    expect(caExpiringText('2027-01-31T15:59:59Z', 'en', t('en'))).toBe(
      'The CA certificate expires on 2027-01-31 23:59:59; contact your administrator in good time.'
    )
    // The start-up check gives the same texts.
    const start = caProblemText(
      { kind: 'ca_missing', tried: ['a', 'b'] },
      'en',
      t('en')
    )
    expect(start).toEqual({
      text: "Cannot sign in: the certificate file needed to connect to the server (ca.pem) is not in the App's folder",
      log: false,
    })
    expect(caProblemOf(err({ kind: 'server' }))).toBeNull()
  })

  it('explain an unverifiable certificate and an unreachable server', () => {
    const tls = signInErrorText(
      err({
        kind: 'tls',
        message: 'TLS error: TLS handshake failed: x',
        cooldown_until_ms: 1,
      }),
      config,
      'zh-CN',
      t('zh-CN')
    )
    expect(tls?.text).toBe(
      '无法验证服务器证书：CA 证书与服务器不符，或服务器证书已过期。请联系管理员。'
    )
    expect(tls).toMatchObject({
      detail: 'TLS error: TLS handshake failed: x',
      log: true,
    })
    const io = signInErrorText(err({ kind: 'io' }), config, 'en', t('en'))
    expect(io?.text).toBe(
      'Cannot connect to the server gw.example.com:8888 (backup ports 8889, 8890 included). Check the network (for example a VPN or similar network) and try again; if it persists, contact your administrator.'
    )
    const direct = signInErrorText(
      err({ kind: 'timeout' }),
      { ...config, direct_addr: '127.0.0.1:7778' },
      'en',
      t('en')
    )
    expect(direct?.text).toMatch(
      /^Cannot connect to the server 127\.0\.0\.1:7778\. /
    )
    // The others are described by the error-code dictionary.
    expect(
      signInErrorText(err({ kind: 'login_rejected' }), config, 'en', t('en'))
    ).toBeNull()
  })
})
