import type { ComponentProps } from "react"
import { Textarea as TextareaPrimitive } from "@ui-sdk/react/textarea"
import { cn } from "cn"

export function Textarea({ className, ...props }: ComponentProps<typeof TextareaPrimitive>) {
  return (
    <TextareaPrimitive
      className={cn(
        "min-h-36 w-full flex-1 resize-none rounded-lg bg-transparent p-2 text-lg leading-relaxed placeholder:text-secondary",
        className,
      )}
      {...props}
    />
  )
}
