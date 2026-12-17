import * as React from "react";
import { Toggle as UiToggle } from "@ui-sdk/react/toggle";
import { cva, type VariantProps } from "class-variance-authority";
import { cn } from "@/lib/utils";

const toggleVariants = cva(
  "inline-flex items-center justify-center gap-1.5 rounded-[6px] font-medium select-none cursor-pointer border console-keycap focus-visible:outline-2 focus-visible:outline-accent disabled:cursor-default disabled:bg-transparent disabled:text-ink-faint disabled:border-hairline",
  {
    variants: {
      tone: {
        neutral:
          "bg-hover-fill border-hairline text-ink data-pressed:bg-segment-off data-pressed:border-ink-dim",
        warn:
          "bg-hover-fill border-hairline text-ink data-pressed:bg-warn data-pressed:border-warn data-pressed:text-background data-pressed:font-semibold",
        info:
          "bg-hover-fill border-hairline text-ink data-pressed:bg-info data-pressed:border-info data-pressed:text-background data-pressed:font-semibold",
        fault:
          "bg-hover-fill border-hairline text-ink data-pressed:bg-fault data-pressed:border-fault data-pressed:text-background data-pressed:font-semibold",
        accent:
          "bg-hover-fill border-hairline text-ink data-pressed:bg-accent data-pressed:border-accent data-pressed:text-accent-ink data-pressed:font-semibold",
      },
      size: {
        control: "h-[3.25rem] min-w-[3rem] px-2.5 text-[0.875rem]",
        row: "h-[3rem] min-w-[3rem] px-2.5 text-[0.875rem]",
        compact: "h-9 min-w-[3rem] px-2 text-[0.8125rem]",
      },
    },
    defaultVariants: {
      tone: "neutral",
      size: "control",
    },
  }
);

export interface ToggleProps
  extends React.ComponentProps<typeof UiToggle>,
    VariantProps<typeof toggleVariants> {
  /** Tinted caused state (e.g. muted by mute group or SIP, ui-design.md §2.2). */
  causedTone?: "warn" | "fault" | "info" | null;
}

export function Toggle({
  className,
  tone,
  size,
  causedTone,
  ...props
}: ToggleProps) {
  const causedClasses =
    !props.pressed && causedTone === "warn"
      ? "bg-warn-tint border-warn text-warn"
      : !props.pressed && causedTone === "fault"
        ? "bg-fault-tint border-fault text-fault"
        : !props.pressed && causedTone === "info"
          ? "bg-info-tint border-info text-info"
          : "";

  return (
    <UiToggle
      className={cn(toggleVariants({ tone, size }), causedClasses, className)}
      {...props}
    />
  );
}
