import { renderToStaticMarkup } from 'react-dom/server'
import { describe, expect, it } from 'vitest'
import { I18nProvider } from '@/i18n/provider'
import { translate } from '@/i18n/translate'
import type { AppConfig, AppError, Lang } from '@/lib/types'
import { SignInForm, type SignInFormProps } from './sign-in-form'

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

const noop = () => undefined

function render(over: Partial<SignInFormProps> = {}, lang: Lang = 'en') {
  const props: SignInFormProps = {
    shell: true,
    config,
    username: 'mgr01',
    password: 'a-password-1',
    onUsername: noop,
    onPassword: noop,
    busy: false,
    attempted: false,
    error: null,
    cooldownLeft: 0,
    lockedMin: null,
    degradedLeft: null,
    onStopRetry: noop,
    onSubmit: noop,
    ...over,
  }
  return renderToStaticMarkup(
    <I18nProvider initial={lang}>
      <SignInForm {...props} />
    </I18nProvider>
  )
}

/** Text as the markup holds it. */
const html = (s: string) =>
  s
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#x27;')

/** The submit button: whether it is disabled, and its label. */
function submit(markup: string): { disabled: boolean; label: string } {
  const m = markup.match(
    /<button([^>]*type="submit"[^>]*)>([\s\S]*?)<\/button>/
  )
  if (!m) throw new Error('no submit button')
  return {
    disabled: /\sdisabled=""/.test(m[1]),
    label: m[2].replace(/<[^>]+>/g, ''),
  }
}

const en = (
  key: Parameters<typeof translate>[1],
  vars?: Record<string, string | number>
) => translate('en', key, vars)

describe('the sign-in form', () => {
  it('asks for the username and the password only', () => {
    const m = render()
    expect(m.match(/<input/g)).toHaveLength(2)
    expect(m).toContain(html(en('auth.username')))
    expect(m).toContain(html(en('auth.password')))
    expect(m).not.toMatch(/role="combobox"|role="checkbox"|<select/)
    for (const gone of [
      'CA certificate',
      'Server address',
      'Browse',
      'Do not verify',
    ]) {
      expect(m).not.toContain(gone)
    }
    expect(m).not.toContain('gw.example.com')
    expect(submit(m)).toEqual({ disabled: false, label: en('auth.submit') })
    expect(submit(render({ password: '' })).disabled).toBe(true)
  })

  it('cannot be sent with connection settings that cannot be used', () => {
    const m = render({
      config: {
        ...config,
        connection_error: {
          file: 'C:\\App\\connection.env',
          key: 'KUNLUN_GATEWAY_ADDR',
          message: 'KUNLUN_GATEWAY_ADDR="no-port" is not host:port',
        },
      },
    })
    expect(submit(m).disabled).toBe(true)
    expect(m).toContain(
      html(
        en('auth.connectionInvalid', {
          where: 'C:\\App\\connection.env: KUNLUN_GATEWAY_ADDR',
        })
      )
    )
    expect(m).toContain(html(en('auth.logFile', { path: config.log_file! })))
  })

  it('shows a CA problem found at start without blocking the button', () => {
    const m = render({
      config: {
        ...config,
        ca_path_used: null,
        ca_problem: {
          kind: 'ca_missing',
          tried: ['C:\\App\\certs\\ca.pem', 'C:\\App\\ca.pem'],
        },
      },
    })
    expect(m).toContain(html(en('auth.caMissing')))
    expect(m).not.toContain(
      html(en('auth.logFile', { path: config.log_file! }))
    )
    expect(submit(m).disabled).toBe(false)
  })

  it('shows the CA problem the shell answered at sign-in', () => {
    const error: AppError = {
      kind: 'ca_unusable',
      message:
        'the CA certificate file "C:\\App\\certs\\ca.pem" cannot be used: certificate 1 (CN=gw) is not a CA certificate',
      retriable: false,
      path: 'C:\\App\\certs\\ca.pem',
      reason: 'certificate 1 (CN=gw) is not a CA certificate',
    }
    const m = render({ attempted: true, error }, 'zh-CN')
    expect(m).toContain(
      html(
        translate('zh-CN', 'auth.caUnusable', {
          path: 'C:\\App\\certs\\ca.pem',
          reason: 'certificate 1 (CN=gw) is not a CA certificate',
        })
      )
    )
    expect(m).toContain(
      html(translate('zh-CN', 'auth.logFile', { path: config.log_file! }))
    )
    expect(submit(m)).toEqual({
      disabled: false,
      label: translate('zh-CN', 'auth.submit'),
    })
  })

  it('counts down on the button after a TLS error', () => {
    const error: AppError = {
      kind: 'tls',
      message:
        'TLS error: TLS handshake failed: invalid peer certificate: UnknownIssuer',
      retriable: false,
      cooldown_until_ms: Date.now() + 15_000,
    }
    const m = render({ attempted: true, error, cooldownLeft: 15 })
    expect(submit(m)).toEqual({
      disabled: true,
      label: en('auth.cooldown', { s: 15 }),
    })
    expect(m).toContain(html(en('auth.tlsFailed')))
    expect(m).toContain(html(error.message))
    expect(
      submit(render({ attempted: true, error, cooldownLeft: 0 })).disabled
    ).toBe(false)
  })

  it('hints at a CA certificate that ends soon', () => {
    const m = render({ config: { ...config, ca_expiring: true } })
    expect(m).toContain('The CA certificate expires on 2027-01-31')
    expect(submit(m).disabled).toBe(false)
  })
})
