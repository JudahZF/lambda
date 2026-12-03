import * as React from "react";
import {
  Tabs as UiTabs,
  TabsList as UiTabsList,
  TabsTab as UiTabsTab,
  TabsPanel as UiTabsPanel,
} from "@ui-sdk/react/tabs";
import { cn } from "@/lib/utils";

export function Tabs({ className, ...props }: React.ComponentProps<typeof UiTabs>) {
  return <UiTabs className={cn("flex flex-col", className)} {...props} />;
}

export function TabsList({
  className,
  ...props
}: React.ComponentProps<typeof UiTabsList>) {
  return (
    <UiTabsList
      className={cn(
        "inline-flex items-center gap-1 rounded-[8px] bg-base p-1 border border-hairline",
        className
      )}
      {...props}
    />
  );
}

export function TabsTab({
  className,
  ...props
}: React.ComponentProps<typeof UiTabsTab>) {
  return (
    <UiTabsTab
      className={cn(
        "inline-flex items-center justify-center h-[3rem] min-w-[3rem] px-3.5 rounded-[6px] text-[0.9375rem] font-medium text-ink-dim cursor-pointer select-none",
        "hover:bg-hover-fill hover:text-ink",
        "data-selected:bg-accent data-selected:text-accent-ink data-selected:font-semibold",
        className
      )}
      {...props}
    />
  );
}

export function TabsPanel({
  className,
  ...props
}: React.ComponentProps<typeof UiTabsPanel>) {
  return <UiTabsPanel className={cn("min-h-0 flex-1", className)} {...props} />;
}
