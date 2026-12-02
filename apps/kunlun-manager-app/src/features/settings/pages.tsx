import { useState } from 'react'
import { useQuery } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { fonts } from '@/config/fonts'
import { RefreshCw } from 'lucide-react'
import { useT } from '@/i18n/provider'
import { LANGS } from '@/i18n/translate'
import { useSession } from '@/stores/session'
import { fundLabel } from '@/lib/fund-name'
import { ipc } from '@/lib/ipc'
import { formatMs, formatUs, getDisplayTz } from '@/lib/time'
import type { AppConfig, CaInfo, FundView, LoginView } from '@/lib/types'
import { useFont } from '@/context/font-provider'
import { useTheme } from '@/context/theme-provider'
import { useFundLabel } from '@/hooks/use-fund-label'
import { useFunds } from '@/hooks/use-funds'
import { useViewer } from '@/hooks/use-viewer'
import { Button } from '@/components/ui/button'
import { StoreModeBadge } from '@/components/badges'
import { KeyValues, OptionSelect } from '@/components/fields'
import { FundRenameDialog } from '@/features/funds/fund-rename-dialog'
import { ContentSection } from './components/content-section'

const LANG_LABELS = { en: 'English', 'zh-CN': '简体中文' } as const

export function SettingsProfile() {
  const { t, lang } = useT()
  const login = useSession((s) => s.login)
  const mode = useSession((s) => s.storeMode)
  const fundName = useFundLabel()
  const { isManager } = useViewer()
  if (!login) return null
  const u = login.session.user
  return (
    <ContentSection title={t('nav.profile')} desc={t('settings.profileDesc')}>
      <div className='space-y-4'>
        <KeyValues
          items={[
            [t('managers.username'), u.username],
            [t('managers.displayName'), u.display_name || '—'],
            [t('common.role'), t(`role.${u.role}`)],
            [t('managers.funds'), u.funds.map(fundName).join(', ') || '—'],
            [t('managers.lastLogin'), formatUs(u.last_login_us, lang)],
            [t('settings.sessionId'), login.session.session_id],
            [
              t('settings.serverTime'),
              formatUs(login.session.server_time_us, lang),
            ],
            [
              t('settings.endpoint'),
              <span key='e' className='font-mono'>
                {login.endpoint}
              </span>,
            ],
            [t('store.mode'), <StoreModeBadge key='m' mode={mode?.mode} />],
          ]}
        />
        <Button asChild variant='outline'>
          <Link to='/change-password'>{t('settings.changePassword')}</Link>
        </Button>
        {isManager ? <MyFunds /> : null}
      </div>
    </ContentSection>
  )
}

/** A manager's funds, each with renaming. */
function MyFunds() {
  const { t } = useT()
  const { funds } = useFunds()
  const [renaming, setRenaming] = useState<FundView | null>(null)
  if (funds.length === 0) return null
  return (
    <div className='space-y-2 pt-2'>
      <div>
        <h4 className='text-sm font-medium'>{t('settings.myFunds')}</h4>
        <p className='text-sm text-muted-foreground'>
          {t('settings.myFundsDesc')}
        </p>
      </div>
      <ul className='divide-y rounded-md border'>
        {funds.map((f) => (
          <li
            key={f.code}
            className='flex items-center justify-between gap-2 px-3 py-2'
          >
            <span className='text-sm'>{fundLabel(f.code, f.name)}</span>
            <Button variant='outline' size='sm' onClick={() => setRenaming(f)}>
              {t('funds.rename')}
            </Button>
          </li>
        ))}
      </ul>
      {renaming ? (
        <FundRenameDialog
          key={renaming.code}
          fund={renaming}
          onOpenChange={(o) => !o && setRenaming(null)}
        />
      ) : null}
    </div>
  )
}

export function SettingsAppearance() {
  const { t, lang, setLang } = useT()
  const { theme, setTheme } = useTheme()
  const { font, setFont } = useFont()
  return (
    <ContentSection
      title={t('nav.appearance')}
      desc={t('settings.appearanceDesc')}
    >
      <div className='grid max-w-sm gap-4'>
        <label className='grid gap-1.5 text-sm'>
          {t('header.language')}
          <OptionSelect
            value={lang}
            onChange={(v) => setLang(v as typeof lang)}
            options={LANGS.map((l) => ({ value: l, label: LANG_LABELS[l] }))}
          />
        </label>
        <label className='grid gap-1.5 text-sm'>
          {t('header.theme')}
          <OptionSelect
            value={theme}
            onChange={(v) => setTheme(v as typeof theme)}
            options={[
              { value: 'light', label: t('header.themeLight') },
              { value: 'dark', label: t('header.themeDark') },
              { value: 'system', label: t('header.themeSystem') },
            ]}
          />
        </label>
        <label className='grid gap-1.5 text-sm'>
          {t('settings.font')}
          <OptionSelect
            value={font}
            onChange={(v) => setFont(v as typeof font)}
            options={fonts.map((f) => ({ value: f, label: f }))}
          />
        </label>
      </div>
    </ContentSection>
  )
}

/** The CA certificate in use: the one of the sign-in, else the one found at start. */
function caInUse(c: AppConfig, login: LoginView | null): CaInfo | null {
  if (login?.ca) return login.ca
  if (!c.ca_path_used) return null
  return {
    path: c.ca_path_used,
    subject: c.ca_subject ?? '',
    not_after: c.ca_not_after ?? '',
    expiring: c.ca_expiring,
  }
}

/** The keys of the connection that the process environment set, for the origin's note. */
function keysFromEnv(c: AppConfig): string[] {
  const names = {
    gateway_addr: 'KUNLUN_GATEWAY_ADDR',
    gateway_backup_ports: 'KUNLUN_GATEWAY_BACKUP_PORTS',
    tls_ca: 'KUNLUN_TLS_CA',
    direct_addr: 'KUNLUN_MANAGER_DIRECT_ADDR',
  } as const
  return (Object.keys(names) as (keyof typeof names)[])
    .filter((k) => c.connection_sources[k] === 'env')
    .map((k) => names[k])
}

export function SettingsConnection() {
  const { t, lang } = useT()
  const c = useSession((s) => s.config)
  const login = useSession((s) => s.login)
  if (!c)
    return (
      <p className='text-sm text-muted-foreground'>{t('auth.outsideShell')}</p>
    )
  const ca = caInUse(c, login)
  const fromEnv = keysFromEnv(c)
  const mono = (key: string, text: React.ReactNode, small = false) => (
    <span
      key={key}
      className={small ? 'font-mono text-xs break-all' : 'font-mono'}
    >
      {text}
    </span>
  )
  const caRows: [React.ReactNode, React.ReactNode][] = c.direct_addr
    ? [[t('settings.caFile'), t('settings.caNotUsed')]]
    : ca
      ? [
          [t('settings.caFile'), mono('c', ca.path, true)],
          [t('settings.caSubject'), mono('s', ca.subject || '—', true)],
          [
            t('settings.caNotAfter'),
            <span
              key='n'
              className={
                ca.expiring ? 'text-amber-600 dark:text-amber-400' : undefined
              }
            >
              {ca.not_after ? formatMs(Date.parse(ca.not_after), lang) : '—'}
            </span>,
          ],
        ]
      : [
          [
            t('settings.caFile'),
            mono(
              'c',
              `${t('settings.caNotFound')}: ${c.ca_candidates.join('; ')}`,
              true
            ),
          ],
        ]
  return (
    <ContentSection
      title={t('nav.connection')}
      desc={t('settings.connectionDesc')}
    >
      <div className='space-y-4'>
        <KeyValues
          items={[
            [t('settings.appVersion'), c.version],
            [
              t('settings.connectionFile'),
              mono('cf', c.connection_file ?? '—', true),
            ],
            [
              t('settings.connectionOrigin'),
              fromEnv.length > 0
                ? `${t(`settings.connOrigin.${c.connection_origin}`)}; ${t('settings.fromEnv', { keys: fromEnv.join(', ') })}`
                : t(`settings.connOrigin.${c.connection_origin}`),
            ],
            ...(c.direct_addr
              ? ([[t('settings.directAddr'), mono('d', c.direct_addr)]] as [
                  React.ReactNode,
                  React.ReactNode,
                ][])
              : ([
                  [t('settings.serverAddr'), mono('g', c.gateway_addr)],
                  [
                    t('settings.backupPorts'),
                    mono(
                      'b',
                      c.gateway_backup_ports.length > 0
                        ? c.gateway_backup_ports.join(', ')
                        : '—'
                    ),
                  ],
                ] as [React.ReactNode, React.ReactNode][])),
            ...caRows,
            [
              t('settings.endpoint'),
              login ? (
                <span key='e' className='font-mono'>
                  {login.endpoint}
                </span>
              ) : (
                '—'
              ),
            ],
            [
              t('settings.envFile'),
              <span
                key='f'
                className='font-mono text-xs break-all'
              >{`${c.env_file} (${c.env_loaded ? t('settings.envLoaded') : t('settings.envMissing')})`}</span>,
            ],
            [t('settings.envOrigin'), t(`settings.origin.${c.env_origin}`)],
            [t('settings.tz'), getDisplayTz()],
            [
              t('settings.retry'),
              t('settings.retryDesc', {
                initial: c.retry.initial_ms / 1000,
                cap: c.retry.cap_ms / 1000,
                max: Math.round(c.retry.max_ms / 60_000),
                queue: c.retry.queue,
              }),
            ],
            [
              t('settings.logFile'),
              <span key='l' className='font-mono text-xs break-all'>
                {c.log_file ?? t('settings.noLogFile')}
              </span>,
            ],
          ]}
        />
        {c.notes.length > 0 ? (
          <div>
            <h4 className='mb-1 text-sm font-medium'>{t('settings.notes')}</h4>
            <ul className='list-disc ps-5 text-sm text-muted-foreground'>
              {c.notes.map((n) => (
                <li key={n}>{n}</li>
              ))}
            </ul>
          </div>
        ) : null}
      </div>
    </ContentSection>
  )
}

export function SettingsLogs() {
  const { t } = useT()
  const q = useQuery({
    queryKey: ['log_tail'],
    queryFn: () => ipc.logTail(300),
    refetchInterval: 5_000,
  })
  return (
    <ContentSection title={t('nav.logs')} desc={t('settings.logsDesc')}>
      <div className='space-y-2'>
        <div className='flex items-center justify-between gap-2'>
          <span className='truncate font-mono text-xs text-muted-foreground'>
            {q.data?.path ?? t('settings.noLogFile')}
          </span>
          <Button variant='outline' size='sm' onClick={() => void q.refetch()}>
            <RefreshCw /> {t('common.refresh')}
          </Button>
        </div>
        <pre className='max-h-[60vh] overflow-auto rounded-md bg-muted p-3 font-mono text-[11px] leading-snug whitespace-pre-wrap'>
          {(q.data?.lines ?? []).join('\n')}
        </pre>
      </div>
    </ContentSection>
  )
}
