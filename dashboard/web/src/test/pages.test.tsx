import { screen, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { baseRoutes, err, makeSession, renderApp } from "./utils";

describe("pages render fixture data", () => {
  it("overview shows health, recoverability and unavailable figures", async () => {
    renderApp("/");
    expect(await screen.findByRole("heading", { name: "Overview" })).toBeInTheDocument();
    expect(await screen.findByText(/Repository size: not reported/i)).toBeInTheDocument();
    expect(await screen.findByRole("table", { name: /applications/i })).toBeInTheDocument();
  });

  it("applications list and detail", async () => {
    const v = renderApp("/apps");
    expect(await screen.findByRole("link", { name: /shop/i })).toBeInTheDocument();
    v.unmount();
    renderApp("/apps/shop");
    expect(await screen.findByRole("heading", { name: "shop" })).toBeInTheDocument();
  });

  it("unknown application shows not found", async () => {
    renderApp("/apps/nope");
    expect(await screen.findByText(/not found|does not exist/i)).toBeInTheDocument();
  });

  it("backups page separates completed from verified", async () => {
    renderApp("/backups");
    expect(await screen.findByText(/Last successful \(completed\)/)).toBeInTheDocument();
    expect(screen.getByText(/Last verified \(recoverable evidence\)/)).toBeInTheDocument();
  });

  it("snapshots never show a size of zero", async () => {
    renderApp("/snapshots");
    const table = await screen.findByRole("table", { name: /snapshots/i });
    expect(within(table).getAllByText(/Not reported/i).length).toBeGreaterThan(0);
    expect(within(table).queryByText(/^0 B$/)).not.toBeInTheDocument();
  });

  it("verification explains the missing doctor endpoint (501)", async () => {
    const routes = { ...baseRoutes(), "GET /api/apps/shop/doctor": err(501, "unsupported", "needs Vaultline 3.1") };
    renderApp("/verification", routes);
    expect(await screen.findByRole("heading", { level: 1, name: /Verification/ })).toBeInTheDocument();
    expect(await screen.findByText(/Vaultline 3\.1/)).toBeInTheDocument();
  });

  it("retention says the CLI applies it", async () => {
    renderApp("/retention");
    expect(await screen.findByText(/Applied by the CLI, not by the dashboard/i)).toBeInTheDocument();
  });

  it("history lists operations with export buttons", async () => {
    renderApp("/history");
    expect(await screen.findByRole("table", { name: "Operation history" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /CSV/ })).toBeEnabled();
    expect(screen.getByRole("button", { name: /JSON/ })).toBeEnabled();
  });

  it("notifications page does not claim external delivery", async () => {
    renderApp("/notifications");
    expect(await screen.findByText("Backup failed for shop")).toBeInTheDocument();
    expect(screen.getByText(/Nothing is sent by e-mail or chat/)).toBeInTheDocument();
  });

  it("diagnostics shows versions and doctor checks", async () => {
    renderApp("/diagnostics");
    expect(await screen.findByText("3.0.1")).toBeInTheDocument();
    expect(await screen.findByRole("table", { name: "Doctor checks" })).toBeInTheDocument();
  });

  it("restore starts at the application step", async () => {
    renderApp("/restore");
    expect(await screen.findByRole("heading", { level: 1, name: /Restore/ })).toBeInTheDocument();
  });

  it.each([
    ["account", /Two-factor authentication/],
    ["users", /Add user/],
    ["sessions", /Active sessions/],
    ["security", /Save settings/],
    ["audit", /Audit log/],
    ["configuration", /Read-only/],
    ["server", /Server information/],
  ])("settings/%s renders for an admin", async (section, text) => {
    renderApp(`/settings/${section}`, baseRoutes(makeSession("admin")));
    expect((await screen.findAllByText(text)).length).toBeGreaterThan(0);
  });
});
