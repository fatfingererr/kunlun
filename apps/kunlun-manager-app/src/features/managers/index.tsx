import { useState } from 'react'
import { MoreHorizontal, Plus } from 'lucide-react'
import { toast } from 'sonner'
import { useT } from '@/i18n/provider'
import { fundLabel } from '@/lib/fund-name'
import { optionalPasswordOk } from '@/lib/password'
import { tempPasswordOf } from '@/lib/temp-password'
import { formatUs } from '@/lib/time'
import type { Role, UserView } from '@/lib/types'
import { useFundLabel } from '@/hooks/use-fund-label'
import { useFunds } from '@/hooks/use-funds'
import { useManagerList, useManagerMutation } from '@/hooks/use-manager'
import { Button } from '@/components/ui/button'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from '@/components/ui/dropdown-menu'
import { Input } from '@/components/ui/input'
import { StatusBadge, ToneBadge } from '@/components/badges'
import { ErrorAlert } from '@/components/error-alert'
import { FundSelect, Field, OptionSelect } from '@/components/fields'
import { PageShell } from '@/components/layout/page-shell'
import { PasswordInput } from '@/components/password-input'
import { SimpleTable, type Column } from '@/components/simple-table'
import { SubmitButton } from '@/components/submit-button'
import {
  TempPasswordDialog,
  type TempPassword,
} from '@/components/temp-password-dialog'

type Action = { kind: 'edit' | 'reset' | 'assign'; user: UserView } | null

export function Managers() {
  const { t, lang } = useT()
  const fundName = useFundLabel()
  const [role, setRole] = useState('')
  const [status, setStatus] = useState('')
  const [fund, setFund] = useState('')
  const list = useManagerList<UserView>('user.list', { role, status, fund })
  const [creating, setCreating] = useState(false)
  const [action, setAction] = useState<Action>(null)
  const [tempPw, setTempPw] = useState<TempPassword | null>(null)
  const unassign = useManagerMutation<UserView>('user.unassign_fund', {
    onSuccess: (a) =>
      toast.success(t('managers.updated', { user: a.result.username })),
    onError: () => undefined,
  })

  const columns: Column<UserView>[] = [
    {
      id: 'username',
      header: t('managers.username'),
      cell: (u) => <span className='font-medium'>{u.username}</span>,
    },
    {
      id: 'display',
      header: t('managers.displayName'),
      cell: (u) => u.display_name || '—',
    },
    { id: 'role', header: t('common.role'), cell: (u) => t(`role.${u.role}`) },
    {
      id: 'status',
      header: t('common.status'),
      cell: (u) => (
        <div className='flex flex-wrap gap-1'>
          <StatusBadge status={u.status} />
          {u.locked_until_us && u.locked_until_us > Date.now() * 1000 ? (
            <ToneBadge tone='bad'>
              {t('managers.locked', {
                time: formatUs(u.locked_until_us, lang),
              })}
            </ToneBadge>
          ) : null}
          {u.must_change_password ? (
            <ToneBadge tone='muted'>{t('managers.mustChange')}</ToneBadge>
          ) : null}
        </div>
      ),
    },
    {
      id: 'funds',
      header: t('managers.funds'),
      cell: (u) => (
        <span className='font-mono'>{u.funds.join(', ') || '—'}</span>
      ),
    },
    {
      id: 'login',
      header: t('managers.lastLogin'),
      cell: (u) => formatUs(u.last_login_us, lang),
    },
    {
      id: 'actions',
      header: '',
      cell: (u) => (
        <DropdownMenu modal={false}>
          <DropdownMenuTrigger asChild>
            <Button variant='ghost' size='icon' className='size-8'>
              <MoreHorizontal className='size-4' />
            </Button>
          </DropdownMenuTrigger>
          <DropdownMenuContent align='end'>
            <DropdownMenuItem
              onClick={() => setAction({ kind: 'edit', user: u })}
            >
              {t('common.edit')}
            </DropdownMenuItem>
            <DropdownMenuItem
              onClick={() => setAction({ kind: 'reset', user: u })}
            >
              {t('managers.resetPassword')}
            </DropdownMenuItem>
            {u.role === 'manager' ? (
              <>
                <DropdownMenuSeparator />
                <DropdownMenuItem
                  onClick={() => setAction({ kind: 'assign', user: u })}
                >
                  {t('managers.assign')}
                </DropdownMenuItem>
                {u.funds.map((b) => (
                  <DropdownMenuItem
                    key={b}
                    onClick={() =>
                      unassign.mutate({ user_id: u.id, fund_code: b })
                    }
                  >
                    {t('managers.unassign', { fund: fundName(b) })}
                  </DropdownMenuItem>
                ))}
              </>
            ) : null}
          </DropdownMenuContent>
        </DropdownMenu>
      ),
    },
  ]

  return (
    <PageShell
      title={t('managers.title')}
      desc={t('managers.desc')}
      actions={
        <Button onClick={() => setCreating(true)}>
          <Plus /> {t('managers.create')}
        </Button>
      }
    >
      <div className='mb-3 flex flex-wrap gap-2'>
        <OptionSelect
          value={role}
          onChange={setRole}
          allLabel={t('common.all')}
          options={[
            { value: 'admin', label: t('role.admin') },
            { value: 'manager', label: t('role.manager') },
          ]}
        />
        <OptionSelect
          value={status}
          onChange={setStatus}
          allLabel={t('common.all')}
          options={[
            { value: 'active', label: t('status.active') },
            { value: 'disabled', label: t('status.disabled') },
          ]}
        />
        <FundSelect value={fund} onChange={setFund} allowAll />
      </div>
      {unassign.error ? (
        <ErrorAlert error={unassign.error} className='mb-3' />
      ) : null}
      <SimpleTable
        columns={columns}
        rows={list.rows}
        rowKey={(u) => String(u.id)}
        loading={list.isLoading}
        error={list.error}
        hasMore={list.hasNextPage}
        loadingMore={list.isFetchingNextPage}
        onLoadMore={() => void list.fetchNextPage()}
      />
      <UserCreateDialog
        open={creating}
        onOpenChange={setCreating}
        onTempPassword={setTempPw}
      />
      {action?.kind === 'edit' ? (
        <UserEditDialog user={action.user} onClose={() => setAction(null)} />
      ) : null}
      {action?.kind === 'reset' ? (
        <UserResetDialog
          user={action.user}
          onClose={() => setAction(null)}
          onTempPassword={setTempPw}
        />
      ) : null}
      {action?.kind === 'assign' ? (
        <UserAssignDialog user={action.user} onClose={() => setAction(null)} />
      ) : null}
      <TempPasswordDialog value={tempPw} onClose={() => setTempPw(null)} />
    </PageShell>
  )
}

function Frame({
  open,
  onOpenChange,
  busy,
  title,
  desc,
  children,
  footer,
}: {
  open: boolean
  onOpenChange: (o: boolean) => void
  busy: boolean
  title: React.ReactNode
  desc?: React.ReactNode
  children?: React.ReactNode
  footer: React.ReactNode
}) {
  return (
    <Dialog open={open} onOpenChange={(o) => !busy && onOpenChange(o)}>
      <DialogContent className='sm:max-w-md'>
        <DialogHeader>
          <DialogTitle>{title}</DialogTitle>
          {desc ? <DialogDescription>{desc}</DialogDescription> : null}
        </DialogHeader>
        {children}
        <DialogFooter>{footer}</DialogFooter>
      </DialogContent>
    </Dialog>
  )
}

function UserCreateDialog({
  open,
  onOpenChange,
  onTempPassword,
}: {
  open: boolean
  onOpenChange: (o: boolean) => void
  onTempPassword: (p: TempPassword) => void
}) {
  const { t } = useT()
  const { funds } = useFunds()
  const [username, setUsername] = useState('')
  const [display, setDisplay] = useState('')
  const [role, setRole] = useState<Role>('manager')
  const [password, setPassword] = useState('')
  const [picked, setPicked] = useState<string[]>([])
  const m = useManagerMutation<{ user: UserView; temp_password?: string }>(
    'user.create',
    {
      onSuccess: (a) => {
        toast.success(t('managers.created', { user: a.result.user.username }))
        const pw = tempPasswordOf(a.result)
        if (pw) onTempPassword({ who: a.result.user.username, password: pw })
        setUsername('')
        setDisplay('')
        setPassword('')
        setPicked([])
        onOpenChange(false)
      },
    }
  )
  const valid = username.trim() !== '' && optionalPasswordOk(password)
  return (
    <Frame
      open={open}
      onOpenChange={onOpenChange}
      busy={m.isPending}
      title={t('managers.create')}
      footer={
        <>
          <Button
            variant='ghost'
            onClick={() => onOpenChange(false)}
            disabled={m.isPending}
          >
            {t('common.cancel')}
          </Button>
          <SubmitButton
            pending={m.isPending}
            entry={m.entry}
            disabled={!valid}
            onClick={() =>
              m.mutate({
                username: username.trim(),
                display_name: display.trim(),
                role,
                ...(password ? { password } : {}),
                funds: role === 'manager' ? picked : [],
              })
            }
          >
            {t('common.create')}
          </SubmitButton>
        </>
      }
    >
      <div className='grid gap-3'>
        <Field label={t('managers.username')}>
          <Input
            value={username}
            onChange={(e) => setUsername(e.target.value)}
            spellCheck={false}
          />
        </Field>
        <Field label={t('managers.displayName')}>
          <Input value={display} onChange={(e) => setDisplay(e.target.value)} />
        </Field>
        <Field label={t('common.role')}>
          <OptionSelect
            value={role}
            onChange={(v) => setRole(v as Role)}
            options={[
              { value: 'manager', label: t('role.manager') },
              { value: 'admin', label: t('role.admin') },
            ]}
          />
        </Field>
        {role === 'manager' ? (
          <Field label={t('managers.funds')}>
            <div className='flex flex-wrap gap-1.5'>
              {funds.map((b) => {
                const on = picked.includes(b.code)
                return (
                  <Button
                    key={b.code}
                    type='button'
                    size='sm'
                    variant={on ? 'default' : 'outline'}
                    onClick={() =>
                      setPicked(
                        on
                          ? picked.filter((x) => x !== b.code)
                          : [...picked, b.code]
                      )
                    }
                  >
                    {fundLabel(b.code, b.name)}
                  </Button>
                )
              })}
            </div>
          </Field>
        ) : null}
        <Field
          label={t('managers.passwordOptional')}
          error={
            optionalPasswordOk(password) ? undefined : t('auth.pwTooShort')
          }
        >
          <PasswordInput
            value={password}
            onChange={(e) => setPassword(e.target.value)}
            autoComplete='new-password'
          />
        </Field>
        {m.error ? <ErrorAlert error={m.error} /> : null}
      </div>
    </Frame>
  )
}

function UserEditDialog({
  user,
  onClose,
}: {
  user: UserView
  onClose: () => void
}) {
  const { t } = useT()
  const [display, setDisplay] = useState(user.display_name)
  const [status, setStatus] = useState(user.status)
  const m = useManagerMutation<UserView>('user.update', {
    onSuccess: (a) => {
      toast.success(t('managers.updated', { user: a.result.username }))
      onClose()
    },
  })
  return (
    <Frame
      open
      onOpenChange={(o) => !o && onClose()}
      busy={m.isPending}
      title={`${t('common.edit')} ${user.username}`}
      footer={
        <>
          <Button variant='ghost' onClick={onClose} disabled={m.isPending}>
            {t('common.cancel')}
          </Button>
          <SubmitButton
            pending={m.isPending}
            entry={m.entry}
            onClick={() =>
              m.mutate({
                user_id: user.id,
                version: user.version,
                display_name: display.trim(),
                ...(status !== user.status ? { status } : {}),
              })
            }
          >
            {t('common.save')}
          </SubmitButton>
        </>
      }
    >
      <div className='grid gap-3'>
        <Field label={t('managers.displayName')}>
          <Input value={display} onChange={(e) => setDisplay(e.target.value)} />
        </Field>
        <Field label={t('common.status')}>
          <OptionSelect
            value={status}
            onChange={(v) => setStatus(v as typeof status)}
            options={[
              { value: 'active', label: t('status.active') },
              { value: 'disabled', label: t('status.disabled') },
            ]}
          />
        </Field>
        {m.error ? <ErrorAlert error={m.error} /> : null}
      </div>
    </Frame>
  )
}

function UserResetDialog({
  user,
  onClose,
  onTempPassword,
}: {
  user: UserView
  onClose: () => void
  onTempPassword: (p: TempPassword) => void
}) {
  const { t } = useT()
  const [password, setPassword] = useState('')
  const m = useManagerMutation<{ version: number; temp_password?: string }>(
    'user.reset_password',
    {
      onSuccess: (a) => {
        toast.success(t('managers.resetDone', { user: user.username }))
        const pw = tempPasswordOf(a.result)
        if (pw) onTempPassword({ who: user.username, password: pw })
        onClose()
      },
    }
  )
  return (
    <Frame
      open
      onOpenChange={(o) => !o && onClose()}
      busy={m.isPending}
      title={t('managers.resetPassword')}
      desc={t('managers.resetDesc', { user: user.username })}
      footer={
        <>
          <Button variant='ghost' onClick={onClose} disabled={m.isPending}>
            {t('common.cancel')}
          </Button>
          <SubmitButton
            pending={m.isPending}
            entry={m.entry}
            variant='destructive'
            disabled={!optionalPasswordOk(password)}
            onClick={() =>
              m.mutate({ user_id: user.id, ...(password ? { password } : {}) })
            }
          >
            {t('managers.resetPassword')}
          </SubmitButton>
        </>
      }
    >
      <div className='grid gap-3'>
        <Field
          label={t('managers.passwordOptional')}
          error={
            optionalPasswordOk(password) ? undefined : t('auth.pwTooShort')
          }
        >
          <PasswordInput
            value={password}
            onChange={(e) => setPassword(e.target.value)}
            autoComplete='new-password'
          />
        </Field>
        {m.error ? <ErrorAlert error={m.error} /> : null}
      </div>
    </Frame>
  )
}

function UserAssignDialog({
  user,
  onClose,
}: {
  user: UserView
  onClose: () => void
}) {
  const { t } = useT()
  const [fund, setFund] = useState('')
  const m = useManagerMutation<UserView>('user.assign_fund', {
    onSuccess: (a) => {
      toast.success(t('managers.updated', { user: a.result.username }))
      onClose()
    },
  })
  return (
    <Frame
      open
      onOpenChange={(o) => !o && onClose()}
      busy={m.isPending}
      title={`${t('managers.assign')} · ${user.username}`}
      footer={
        <>
          <Button variant='ghost' onClick={onClose} disabled={m.isPending}>
            {t('common.cancel')}
          </Button>
          <SubmitButton
            pending={m.isPending}
            entry={m.entry}
            disabled={fund === ''}
            onClick={() => m.mutate({ user_id: user.id, fund_code: fund })}
          >
            {t('common.save')}
          </SubmitButton>
        </>
      }
    >
      <div className='grid gap-3'>
        <Field label={t('common.fund')}>
          <FundSelect value={fund} onChange={setFund} />
        </Field>
        {m.error ? <ErrorAlert error={m.error} /> : null}
      </div>
    </Frame>
  )
}
