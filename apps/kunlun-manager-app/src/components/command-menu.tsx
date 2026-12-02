import React from 'react'
import { useNavigate } from '@tanstack/react-router'
import { ArrowRight } from 'lucide-react'
import { useT } from '@/i18n/provider'
import { useSession } from '@/stores/session'
import { navFor } from '@/lib/nav'
import { useSearch } from '@/context/search-provider'
import {
  CommandDialog,
  CommandEmpty,
  CommandGroup,
  CommandInput,
  CommandItem,
  CommandList,
} from '@/components/ui/command'
import { ScrollArea } from './ui/scroll-area'

/** The page search: every page the signed-in role can open. */
export function CommandMenu() {
  const navigate = useNavigate()
  const { open, setOpen } = useSearch()
  const { t } = useT()
  const role = useSession((s) => s.login?.session.user.role)

  const run = React.useCallback(
    (url: string) => {
      setOpen(false)
      void navigate({ to: url })
    },
    [setOpen, navigate]
  )

  return (
    <CommandDialog modal open={open} onOpenChange={setOpen}>
      <CommandInput placeholder={t('header.search')} />
      <CommandList>
        <ScrollArea type='hover' className='h-72 pe-1'>
          <CommandEmpty>{t('header.searchEmpty')}</CommandEmpty>
          {navFor(role).map((group) => (
            <CommandGroup key={group.key} heading={t(group.key)}>
              {group.items.map((item) => (
                <CommandItem
                  key={item.url}
                  value={`${t(item.key)} ${item.url}`}
                  onSelect={() => run(item.url)}
                >
                  <div className='flex size-4 items-center justify-center'>
                    <ArrowRight className='size-2 text-muted-foreground/80' />
                  </div>
                  {t(item.key)}
                </CommandItem>
              ))}
            </CommandGroup>
          ))}
        </ScrollArea>
      </CommandList>
    </CommandDialog>
  )
}
