import * as React from "react";
import {
  Popover as UiPopover,
  PopoverTrigger as UiPopoverTrigger,
  PopoverContent as UiPopoverContent,
  PopoverTitle as UiPopoverTitle,
  PopoverClose as UiPopoverClose,
} from "@ui-sdk/react/popover";
import { cn } from "@/lib/utils";

export const Popover = UiPopover;
export const PopoverTrigger = UiPopoverTrigger;
export const PopoverClose = UiPopoverClose;

export function PopoverContent({
  className,
  ...props
}: React.ComponentProps<typeof UiPopoverContent>) {
  return (
    <UiPopoverContent
      className={cn(
        "z-50 w-[min(27.5rem,calc(100vw-24px))] max-h-[min(75vh,calc(100vh-160px))] overflow-y-auto",
        "rounded-[10px] border border-hairline bg-surface p-4 text-ink shadow-2xl",
        className
      )}
      {...props}
    />
  );
}

export function PopoverTitle({
  className,
  ...props
}: React.ComponentProps<typeof UiPopoverTitle>) {
  return (
    <UiPopoverTitle
      className={cn("text-[1.0625rem] font-semibold text-ink mb-2", className)}
      {...props}
    />
  );
}
