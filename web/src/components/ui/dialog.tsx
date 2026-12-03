import * as React from "react";
import {
  Dialog as UiDialog,
  DialogBackdrop as UiDialogBackdrop,
  DialogContent as UiDialogContent,
  DialogTitle as UiDialogTitle,
  DialogDescription as UiDialogDescription,
  DialogClose as UiDialogClose,
  DialogTrigger as UiDialogTrigger,
} from "@ui-sdk/react/dialog";
import { cn } from "@/lib/utils";

export const Dialog = UiDialog;
export const DialogTrigger = UiDialogTrigger;
export const DialogClose = UiDialogClose;

export function DialogBackdrop({
  className,
  ...props
}: React.ComponentProps<typeof UiDialogBackdrop>) {
  return (
    <UiDialogBackdrop
      className={cn("fixed inset-0 z-40 bg-black/70", className)}
      {...props}
    />
  );
}

export function DialogContent({
  className,
  ...props
}: React.ComponentProps<typeof UiDialogContent>) {
  return (
    <UiDialogContent
      className={cn(
        "fixed left-1/2 top-1/2 z-50 -translate-x-1/2 -translate-y-1/2",
        "w-[min(27.5rem,calc(100vw-24px))] max-h-[calc(100vh-24px)] overflow-y-auto",
        "rounded-[10px] border border-hairline bg-surface p-5 text-ink shadow-2xl",
        className
      )}
      {...props}
    />
  );
}

export function DialogTitle({
  className,
  ...props
}: React.ComponentProps<typeof UiDialogTitle>) {
  return (
    <UiDialogTitle
      className={cn("text-[1.125rem] font-semibold text-ink", className)}
      {...props}
    />
  );
}

export function DialogDescription({
  className,
  ...props
}: React.ComponentProps<typeof UiDialogDescription>) {
  return (
    <UiDialogDescription
      className={cn("text-[0.875rem] text-ink-dim", className)}
      {...props}
    />
  );
}
