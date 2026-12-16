import * as React from "react";
import { Button as UiButton } from "@ui-sdk/react/button";
import { cva, type VariantProps } from "class-variance-authority";
import { cn } from "@/lib/utils";

export const buttonVariants = cva(
  "inline-flex items-center justify-center gap-1.5 whitespace-nowrap rounded-[6px] font-medium select-none cursor-pointer disabled:cursor-default disabled:bg-transparent disabled:text-ink-faint disabled:border-hairline focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-1",
  {
    variants: {
      variant: {
        default:
          "bg-hover-fill text-ink border border-hairline console-keycap hover:border-ink-faint active:bg-segment-off",
        primary:
          "bg-accent text-accent-ink border border-accent console-keycap hover:brightness-110",
        ghost:
          "bg-transparent text-ink-dim hover:bg-hover-fill hover:text-ink border border-transparent",
        warn:
          "bg-warn text-background font-semibold border border-warn console-keycap",
        warnTint:
          "bg-warn-tint text-warn border border-warn",
        fault:
          "bg-fault text-background font-semibold border border-fault console-keycap",
        faultTint:
          "bg-fault-tint text-fault border border-fault",
        info:
          "bg-info text-background font-semibold border border-info console-keycap",
        infoTint:
          "bg-info-tint text-info border border-info",
        outline:
          "bg-surface text-ink border border-hairline hover:bg-hover-fill",
      },
      size: {
        /** 52px live show control target (ui-design.md §2 CONTROL) */
        control: "h-[3.25rem] min-w-[3rem] px-3 text-[0.9375rem]",
        /** 48px row / touch target (ui-design.md §2 ROW / TARGET) */
        row: "h-[3rem] min-w-[3rem] px-3 text-[0.9375rem]",
        /** Compact desktop / secondary button (still expands hit area when wrapped) */
        compact: "h-9 px-2.5 text-[0.875rem]",
        /** 48x48 icon control */
        icon: "h-[3rem] w-[3rem] p-0",
      },
    },
    defaultVariants: {
      variant: "default",
      size: "control",
    },
  }
);

export interface ButtonProps
  extends React.ComponentProps<typeof UiButton>,
    VariantProps<typeof buttonVariants> {
  /** Touch-accessible reason shown on press when disabled (ui-design.md §2.2). */
  disabledReason?: string;
  onDisabledPress?: (reason: string) => void;
}

export function Button({
  className,
  variant,
  size,
  disabled,
  disabledReason,
  onDisabledPress,
  onClick,
  ...props
}: ButtonProps) {
  if (disabled && disabledReason && onDisabledPress) {
    return (
      <button
        type="button"
        aria-disabled="true"
        title={disabledReason}
        onClick={() => onDisabledPress(disabledReason)}
        className={cn(
          buttonVariants({ variant, size }),
          "bg-transparent text-ink-faint border-hairline cursor-default",
          className
        )}
      >
        {typeof props.children === "function" ? null : props.children}
      </button>
    );
  }
  return (
    <UiButton
      disabled={disabled}
      title={disabled ? disabledReason : props.title}
      onClick={onClick}
      className={cn(buttonVariants({ variant, size }), className)}
      {...props}
    />
  );
}
