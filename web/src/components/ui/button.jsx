import * as React from 'react'
import { Slot } from '@radix-ui/react-slot'
import { cva } from 'class-variance-authority'

import { cn } from '../../lib/utils'

const buttonVariants = cva(
  'inline-flex shrink-0 items-center justify-center gap-1.5 whitespace-nowrap rounded-md text-[13px] font-medium transition-[background-color,border-color,color,opacity] duration-150 disabled:pointer-events-none disabled:opacity-50 [&_svg]:pointer-events-none [&_svg]:shrink-0 [&_svg]:size-4',
  {
    variants: {
      variant: {
        default: 'bg-action text-action-foreground hover:bg-action/90',
        primary: 'bg-action text-action-foreground hover:bg-action/90',
        secondary: 'border border-border bg-card text-foreground hover:border-border-strong hover:bg-surface-2',
        outline: 'border border-border bg-card text-foreground hover:border-border-strong hover:bg-surface-2',
        outlineAction: 'border border-action bg-surface-1 text-action-text hover:bg-surface-2',
        ghost: 'text-muted-foreground hover:bg-surface-2 hover:text-foreground',
        destructive: 'bg-destructive text-destructive-foreground hover:bg-destructive/90',
        danger: 'bg-destructive text-destructive-foreground hover:bg-destructive/90',
        link: 'text-primary-text underline-offset-4 hover:underline',
      },
      size: {
        xs: 'h-6 rounded-sm px-2 text-[12px]',
        sm: 'h-7 rounded-md px-2.5 text-xs',
        default: 'h-8 px-3',
        md: 'h-8 px-3',
        lg: 'h-9 px-4 text-[14px]',
        icon: 'h-7 w-7 rounded-md p-0',
        'icon-sm': 'h-6 w-6 rounded-sm p-0',
        'icon-lg': 'h-8 w-8 rounded-md p-0',
      },
    },
    defaultVariants: {
      variant: 'default',
      size: 'md',
    },
  },
)

const Button = React.forwardRef(({ className, variant, size, asChild = false, ...props }, ref) => {
  const Comp = asChild ? Slot : 'button'
  return (
    <Comp
      ref={ref}
      className={cn(buttonVariants({ variant, size, className }))}
      {...props}
    />
  )
})
Button.displayName = 'Button'

export { Button, buttonVariants }
