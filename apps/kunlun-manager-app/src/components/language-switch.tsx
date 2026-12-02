import { Check, Languages } from 'lucide-react'
import { useT } from '@/i18n/provider'
import { cn } from '@/lib/utils'
import { Button } from '@/components/ui/button'
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from '@/components/ui/dropdown-menu'

const LABELS = { en: 'English', 'zh-CN': '简体中文' } as const

export function LanguageSwitch() {
  const { lang, setLang, t } = useT()
  return (
    <DropdownMenu modal={false}>
      <DropdownMenuTrigger asChild>
        <Button
          variant='ghost'
          size='icon'
          className='rounded-full'
          aria-label={t('header.language')}
        >
          <Languages className='size-[1.2rem]' />
        </Button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align='end'>
        {(Object.keys(LABELS) as (keyof typeof LABELS)[]).map((l) => (
          <DropdownMenuItem key={l} onClick={() => setLang(l)}>
            {LABELS[l]}
            <Check
              size={14}
              className={cn('ms-auto', lang !== l && 'hidden')}
            />
          </DropdownMenuItem>
        ))}
      </DropdownMenuContent>
    </DropdownMenu>
  )
}
