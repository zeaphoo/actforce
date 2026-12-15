import * as React from 'react'
import { cn } from '../../lib/utils'

const Input = React.forwardRef(({ className, type = 'text', ...props }, ref) => (
  <input
    ref={ref}
    type={type}
    className={cn(
      'h-9 w-full rounded-md border border-input bg-background px-3 text-[13px] text-foreground',
      'placeholder:text-muted-foreground/70',
      'transition-[border-color,box-shadow] duration-150 focus:border-primary focus:outline-none focus-visible:outline-none focus:ring-2 focus:ring-primary/15',
      'disabled:cursor-not-allowed disabled:opacity-50',
      className,
    )}
    {...props}
  />
))
Input.displayName = 'Input'

const Textarea = React.forwardRef(({ className, ...props }, ref) => (
  <textarea
    ref={ref}
    className={cn(
      'w-full resize-none rounded-md border border-input bg-background px-3 py-2 text-[13px] leading-5 text-foreground',
      'placeholder:text-muted-foreground/70',
      'transition-[border-color,box-shadow] duration-150 focus:border-primary focus:outline-none focus-visible:outline-none focus:ring-2 focus:ring-primary/15',
      'disabled:cursor-not-allowed disabled:opacity-50',
      className,
    )}
    {...props}
  />
))
Textarea.displayName = 'Textarea'

const Select = React.forwardRef(({ className, children, ...props }, ref) => (
  <select
    ref={ref}
    className={cn(
      'h-9 w-full rounded-md border border-input bg-background px-3 text-[13px] text-foreground',
      'focus:border-primary focus:outline-none focus-visible:outline-none focus:ring-2 focus:ring-primary/15',
      className,
    )}
    {...props}
  >
    {children}
  </select>
))
Select.displayName = 'Select'

export { Input, Textarea, Select }
