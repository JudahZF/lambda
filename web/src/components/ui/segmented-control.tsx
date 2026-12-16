import * as React from "react";
import {
  SegmentedControl as UiSegmentedControl,
  SegmentedControlItem as UiSegmentedControlItem,
} from "@ui-sdk/react/segmented-control";
import { cn } from "@/lib/utils";

export function SegmentedControl({
  className,
  ...props
}: React.ComponentProps<typeof UiSegmentedControl>) {
  return (
    <UiSegmentedControl
      className={cn(
        "inline-flex items-stretch rounded-[6px] bg-base p-0.5 border border-hairline",
        className
      )}
      {...props}
    />
  );
}

export function SegmentedControlItem({
  className,
  ...props
}: React.ComponentProps<typeof UiSegmentedControlItem>) {
  return (
    <UiSegmentedControlItem
      className={cn(
        "flex-auto inline-flex items-center justify-center min-h-12 min-w-12 px-2.5 rounded-[4px] text-[0.875rem] font-medium text-ink-dim cursor-pointer select-none",
        "hover:bg-hover-fill hover:text-ink",
        "data-checked:bg-accent data-checked:text-accent-ink data-checked:font-semibold",
        "data-disabled:opacity-40 data-disabled:cursor-default",
        className
      )}
      {...props}
    />
  );
}
