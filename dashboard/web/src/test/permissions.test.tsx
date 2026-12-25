import { screen, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { baseRoutes, makeSession, renderApp } from "./utils";

const mainNav = () => within(screen.getAllByRole("navigation", { name: "Main" })[0]!);

describe("the interface follows session.permissions", () => {
  it("a viewer has no backup, verify or restore actions", async () => {
    renderApp("/backups", baseRoutes(makeSession("viewer")));
    expect(await screen.findByRole("heading", { level: 1, name: /Backups/ })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /Start backup/ })).not.toBeInTheDocument();
    expect(mainNav().queryByRole("link", { name: "Restore" })).not.toBeInTheDocument();
  });

  it("a viewer opening /restore is told the role cannot restore", async () => {
    renderApp("/restore", baseRoutes(makeSession("viewer")));
    expect(await screen.findByText("Your role cannot restore")).toBeInTheDocument();
  });

  it("a viewer has no verify button on the application page", async () => {
    renderApp("/apps/shop", baseRoutes(makeSession("viewer")));
    expect(await screen.findByRole("heading", { name: "shop" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /Verify latest|Start backup/ })).not.toBeInTheDocument();
  });

  it("an operator can start a backup and reach restore", async () => {
    renderApp("/backups", baseRoutes(makeSession("operator")));
    expect(await screen.findByRole("button", { name: /Start backup/ })).toBeInTheDocument();
    expect(mainNav().getByRole("link", { name: "Restore" })).toBeInTheDocument();
  });

  it("an operator has no administration sections", async () => {
    renderApp("/settings/account", baseRoutes(makeSession("operator")));
    const nav = within(await screen.findByRole("navigation", { name: "Settings" }));
    expect(nav.getByRole("link", { name: "My account" })).toBeInTheDocument();
    for (const name of ["Users", "Sessions", "Security", "Audit log"]) {
      expect(nav.queryByRole("link", { name })).not.toBeInTheDocument();
    }
  });

  it("an operator typing an admin URL sees no admin data", async () => {
    const { calls } = renderApp("/settings/users", baseRoutes(makeSession("operator")));
    expect(await screen.findByText("You do not have access to this section")).toBeInTheDocument();
    expect(calls.some((c) => c.path === "/api/users")).toBe(false);
  });

  it("an administrator sees every settings section", async () => {
    renderApp("/settings/account", baseRoutes(makeSession("admin")));
    const nav = within(await screen.findByRole("navigation", { name: "Settings" }));
    for (const name of ["Users", "Sessions", "Security", "Audit log", "Configuration"]) {
      expect(nav.getByRole("link", { name })).toBeInTheDocument();
    }
  });
});
