import * as React from "react";
import { Switch as UiSwitch, SwitchThumb as UiSwitchThumb } from "@ui-sdk/react/switch";
import { Input as UiInput } from "@ui-sdk/react/input";
import { cn } from "@/lib/utils";

export function Switch({
  className,
  ...props
}: React.ComponentProps<typeof UiSwitch>) {
  return (
    <UiSwitch
      className={cn(
        "relative inline-flex h-[2rem] w-[3.5rem] shrink-0 items-center rounded-full border border-hairline bg-segment-off cursor-pointer p-0.5",
        "data-checked:bg-accent data-checked:border-accent",
        "data-disabled:opacity-40 data-disabled:cursor-default",
        className
      )}
      {...props}
    >
      <UiSwitchThumb className="block h-[1.5rem] w-[1.5rem] rounded-full bg-ink translate-x-0 data-checked:translate-x-[1.5rem]" />
    </UiSwitch>
  );
}

export function Input({
  className,
  ...props
}: React.ComponentProps<typeof UiInput>) {
  return (
    <UiInput
      className={cn(
        "h-[3rem] w-full rounded-[6px] border border-hairline bg-base px-3 text-[0.9375rem] text-ink placeholder:text-ink-dim",
        "focus-visible:outline-2 focus-visible:outline-accent",
        "disabled:opacity-40",
        className
      )}
      {...props}
    />
  );
}

export type StatusTone = "success" | "warn" | "fault" | "info" | "dim";

export function StatusPill({
  tone,
  label,
  className,
}: {
  tone: StatusTone;
  label: string;
  className?: string;
}) {
  const dotColor =
    tone === "success"
      ? "bg-success"
      : tone === "warn"
        ? "bg-warn"
        : tone === "fault"
          ? "bg-fault"
          : tone === "info"
            ? "bg-info"
            : "bg-ink-faint";
  const textColor =
    tone === "warn"
      ? "text-warn"
      : tone === "fault"
        ? "text-fault"
        : tone === "dim"
          ? "text-ink-dim"
          : "text-ink";
  return (
    <span
      className={cn(
        "inline-flex items-center gap-1.5 text-[0.875rem] leading-none whitespace-nowrap",
        textColor,
        className
      )}
    >
      <span className={cn("h-2 w-2 rounded-full shrink-0", dotColor)} aria-hidden="true" />
      <span>{label}</span>
    </span>
  );
}

export function Card({
  className,
  ...props
}: React.HTMLAttributes<HTMLDivElement>) {
  return (
    <div
      className={cn(
        "rounded-[10px] border border-hairline bg-surface p-4",
        className
      )}
      {...props}
    />
  );
}
