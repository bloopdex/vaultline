import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import { LevelBadge, RecoverableBadge } from "../components/ui/badge";
import { CopyId, Stat } from "../components/ui/data";
import { Field, Input } from "../components/ui/form";
import { TooltipProvider } from "../components/ui/menu";

describe("ui components", () => {
  it("Stat shows why a value is missing instead of zero", () => {
    render(<Stat label="Repository size" value={null} />);
    expect(screen.getByText("Not reported")).toBeInTheDocument();
    expect(screen.queryByText("0")).not.toBeInTheDocument();
  });

  it("Stat shows a real zero when the value is zero", () => {
    render(<Stat label="Missed runs" value={0} />);
    expect(screen.getByText("0")).toBeInTheDocument();
  });

  it("LevelBadge says not verified when there is no level", () => {
    render(<LevelBadge level={null} />);
    expect(screen.getByText("Not verified")).toBeInTheDocument();
  });

  it("RecoverableBadge only says recoverable for an explicit yes", () => {
    const { rerender } = render(<RecoverableBadge value="yes" />);
    expect(screen.getByText("Recoverable")).toBeInTheDocument();
    rerender(<RecoverableBadge value={undefined} />);
    expect(screen.getByText("Recoverability unknown")).toBeInTheDocument();
    rerender(<RecoverableBadge value="no" />);
    expect(screen.getByText("Not recoverable")).toBeInTheDocument();
  });

  it("CopyId copies the full id", async () => {
    const user = userEvent.setup();
    render(
      <TooltipProvider>
        <CopyId id="shop-1798210826-1e2315b8" keep={8} />
      </TooltipProvider>,
    );
    await user.click(screen.getByRole("button", { name: "Copy shop-1798210826-1e2315b8" }));
    // user-event installs its own clipboard; read back what was written.
    expect(await navigator.clipboard.readText()).toBe("shop-1798210826-1e2315b8");
  });

  it("Field wires the label, hint and error to the control", () => {
    render(
      <Field label="Username" hint="Lower-case" error="Required">
        {(f) => <Input id={f.id} aria-describedby={f.describedBy} aria-invalid={f.invalid} />}
      </Field>,
    );
    const input = screen.getByLabelText("Username");
    expect(input).toHaveAccessibleDescription(/Lower-case.*Required/);
    expect(input).toHaveAttribute("aria-invalid", "true");
    expect(screen.getByRole("alert")).toHaveTextContent("Required");
  });
});
