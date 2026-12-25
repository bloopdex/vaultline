import type { ReactNode } from "react";
import { DropdownMenu as M, Popover as P, Tooltip as T } from "radix-ui";
import { cn } from "../../lib/cn";

const panel = "z-50 min-w-44 rounded-lg border border-border bg-bg p-1 shadow-lg";

export const Menu = M.Root;
export const MenuTrigger = M.Trigger;
export function MenuContent({ children, align = "end" }: { children: ReactNode; align?: "start" | "end" }) {
  return (
    <M.Portal>
      <M.Content align={align} sideOffset={6} className={panel}>
        {children}
      </M.Content>
    </M.Portal>
  );
}
export function MenuItem({
  children,
  onSelect,
  danger,
  disabled,
}: {
  children: ReactNode;
  onSelect?(): void;
  danger?: boolean;
  disabled?: boolean;
}) {
  return (
    <M.Item
      disabled={disabled}
      onSelect={onSelect}
      className={cn(
        "flex cursor-default items-center gap-2 rounded-md px-2 py-1.5 text-sm outline-none select-none",
        "data-[disabled]:opacity-50 data-[highlighted]:bg-muted [&_svg]:size-4",
        danger ? "text-fail" : "text-fg",
      )}
    >
      {children}
    </M.Item>
  );
}
export const MenuLabel = ({ children }: { children: ReactNode }) => (
  <M.Label className="px-2 py-1.5 text-xs text-fg-muted">{children}</M.Label>
);
export const MenuSeparator = () => <M.Separator className="my-1 h-px bg-border" />;
export const MenuRadioGroup = M.RadioGroup;
export function MenuRadioItem({ value, children }: { value: string; children: ReactNode }) {
  return (
    <M.RadioItem
      value={value}
      className="flex cursor-default items-center gap-2 rounded-md px-2 py-1.5 text-sm text-fg outline-none data-[highlighted]:bg-muted data-[state=checked]:font-medium [&_svg]:size-4"
    >
      <span className="flex size-4 items-center justify-center">
        <M.ItemIndicator>
          <span className="block size-1.5 rounded-full bg-primary" />
        </M.ItemIndicator>
      </span>
      {children}
    </M.RadioItem>
  );
}

export const Popover = P.Root;
export const PopoverTrigger = P.Trigger;
export function PopoverContent({ children, className }: { children: ReactNode; className?: string }) {
  return (
    <P.Portal>
      <P.Content align="end" sideOffset={6} className={cn(panel, "p-0", className)}>
        {children}
      </P.Content>
    </P.Portal>
  );
}

export const TooltipProvider = T.Provider;
export function Tooltip({ content, children }: { content: ReactNode; children: ReactNode }) {
  return (
    <T.Root>
      <T.Trigger asChild>{children}</T.Trigger>
      <T.Portal>
        <T.Content
          sideOffset={4}
          className="z-50 max-w-xs rounded-md border border-border bg-fg px-2 py-1 text-xs text-bg shadow"
        >
          {content}
        </T.Content>
      </T.Portal>
    </T.Root>
  );
}
