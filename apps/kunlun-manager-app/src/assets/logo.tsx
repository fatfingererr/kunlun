import { type SVGProps } from 'react'
import { cn } from '@/lib/utils'

/** The kunlun mark: two peaks over a line (the same drawing as the App icon). */
export function Logo({ className, ...props }: SVGProps<SVGSVGElement>) {
  return (
    <svg
      viewBox='0 0 1024 1024'
      xmlns='http://www.w3.org/2000/svg'
      className={cn('size-6', className)}
      {...props}
    >
      <title>kunlun</title>
      <rect width='1024' height='1024' rx='224' fill='#0f172a' />
      <path d='M152 744 L392 344 L516 548 L644 296 L872 744 Z' fill='#e2e8f0' />
      <path d='M644 296 L712 430 L668 404 L630 452 L592 398 Z' fill='#94a3b8' />
      <path d='M392 344 L446 434 L408 418 L374 452 L346 420 Z' fill='#94a3b8' />
      <rect x='152' y='784' width='720' height='56' rx='28' fill='#38bdf8' />
    </svg>
  )
}
