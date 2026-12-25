import type { HTMLAttributes, ReactNode, TdHTMLAttributes, ThHTMLAttributes } from "react";
import { cn } from "../../lib/cn";

export function Table({ children, className, label }: { children: ReactNode; className?: string; label?: string }) {
  // relative: sr-only cells are positioned and would otherwise escape the scroll box and widen the page.
  return (
    <div className="relative w-full overflow-x-auto">
      <table className={cn("w-full border-collapse text-left text-sm", className)} aria-label={label}>
        {children}
      </table>
    </div>
  );
}
export const THead = ({ children }: { children: ReactNode }) => (
  <thead className="border-b border-border bg-surface text-xs text-fg-muted">{children}</thead>
);
export const TBody = ({ children }: { children: ReactNode }) => (
  <tbody className="divide-y divide-border">{children}</tbody>
);
export function Th({ className, ...props }: ThHTMLAttributes<HTMLTableCellElement>) {
  return <th scope="col" className={cn("px-4 py-2 font-medium whitespace-nowrap", className)} {...props} />;
}
export function Td({ className, ...props }: TdHTMLAttributes<HTMLTableCellElement>) {
  return <td className={cn("px-4 py-2.5 align-middle", className)} {...props} />;
}
export function Tr({ className, onClick, ...props }: HTMLAttributes<HTMLTableRowElement>) {
  return (
    <tr
      className={cn("vl-row", onClick && "cursor-pointer hover:bg-surface", className)}
      onClick={onClick}
      {...props}
    />
  );
}
