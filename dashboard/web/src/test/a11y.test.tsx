import { screen, waitFor } from "@testing-library/react";
import axe from "axe-core";
import { describe, expect, it } from "vitest";
import { baseRoutes, renderApp } from "./utils";

// jsdom does not lay out or paint, so axe cannot measure contrast here;
// contrast.test.ts checks the colour tokens of both themes instead.
async function violations() {
  const result = await axe.run(document.body, { rules: { "color-contrast": { enabled: false } } });
  return result.violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.target.join(" ")).join(", ")}`);
}

const PAGES: [string, RegExp][] = [
  ["/", /Overview/],
  ["/apps/shop", /shop/],
  ["/backups", /Backups/],
  ["/snapshots", /Snapshots/],
  ["/restore", /Restore/],
  ["/verification", /Verification/],
  ["/retention", /Retention/],
  ["/history", /Operation history/],
  ["/notifications", /Notifications/],
  ["/diagnostics", /Diagnostics/],
  ["/settings/account", /Settings/],
  ["/settings/users", /Settings/],
];

describe.each(["light", "dark"] as const)("axe, %s theme", (theme) => {
  it("login page", async () => {
    localStorage.setItem("vaultline-theme", theme);
    renderApp("/login", baseRoutes(null));
    await screen.findByRole("heading", { name: "Sign in" });
    expect(document.documentElement.classList.contains("dark")).toBe(theme === "dark");
    expect(await violations()).toEqual([]);
  });

  it.each(PAGES)("%s", async (path, heading) => {
    // Signed in, the theme saved on the server wins over the local one.
    const routes = baseRoutes();
    routes["GET /api/account/preferences"] = { body: { theme, density: "comfortable", default_app: null } };
    renderApp(path, routes);
    await screen.findByRole("heading", { level: 1, name: heading });
    await waitFor(() => expect(document.documentElement.classList.contains("dark")).toBe(theme === "dark"));
    await waitFor(() => expect(screen.queryAllByRole("status", { name: /loading/i })).toHaveLength(0));
    expect(document.documentElement.classList.contains("dark")).toBe(theme === "dark");
    expect(await violations()).toEqual([]);
  });
});
