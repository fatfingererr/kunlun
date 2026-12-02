import {
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from '@/components/ui/tooltip'

/** Its children with `lines` on hover, one per line; the children alone without lines. */
export function HoverLines({
  lines,
  children,
}: {
  lines: string[]
  children: React.ReactNode
}) {
  if (lines.length === 0) return <>{children}</>
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <span className='cursor-default underline decoration-muted-foreground/50 decoration-dotted underline-offset-4'>
          {children}
        </span>
      </TooltipTrigger>
      <TooltipContent className='max-w-md'>
        {lines.map((l, i) => (
          <div key={i}>{l}</div>
        ))}
      </TooltipContent>
    </Tooltip>
  )
}
