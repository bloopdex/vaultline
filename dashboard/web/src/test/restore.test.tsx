import { screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import opStart from "./fixtures/op-start.json";
import opsDone from "./fixtures/operations-done.json";
import { baseRoutes, err, makeSession, renderApp, system } from "./utils";

const preview = opsDone.operations[0]!;

function restoreRoutes(role: "admin" | "operator" | "viewer" = "admin") {
  const routes = baseRoutes(makeSession(role));
  let posts = 0;
  routes["POST /api/apps/shop/operations"] = ({ body }) => {
    const kind = (body as { kind: string }).kind;
    if (kind === "restore" && ++posts === 1) return err(403, "reauth-required");
    return { status: 202, body: { ...opStart, id: kind === "restore" ? "op-2" : "op-1", kind } };
  };
  routes["GET /api/operations/op-1"] = { body: preview };
  routes["GET /api/operations/op-2"] = { body: { ...preview, id: "op-2", kind: "restore" } };
  routes["POST /api/auth/reauth"] = { body: { reauth_until: "2026-12-25T16:00:00Z" } };
  return routes;
}

async function toPreview(user: ReturnType<typeof userEvent.setup>) {
  await user.click(await screen.findByRole("button", { name: "Continue" })); // application
  await user.click(await screen.findByRole("button", { name: "Continue" })); // snapshot
  await user.click(await screen.findByRole("button", { name: "Continue" })); // scope
  await user.click(await screen.findByRole("button", { name: /Run preview/ }));
}

describe("restore", () => {
  it("a viewer previews but cannot go on to a real restore", async () => {
    const user = userEvent.setup();
    const { calls } = renderApp("/restore", restoreRoutes("viewer"));
    await toPreview(user);
    expect(await screen.findByText(/Your role can preview restores but not run them/)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Continue to confirmation" })).not.toBeInTheDocument();
    const kinds = calls.filter((c) => c.method === "POST" && c.path === "/api/apps/shop/operations").map((c) => (c.body as { kind: string }).kind);
    expect(kinds).toEqual(["restore-preview"]);
  });

  it("previews, asks for the app name and identity, then restores", async () => {
    const user = userEvent.setup();
    const { calls } = renderApp("/restore", restoreRoutes());
    await toPreview(user);
    expect(await screen.findByText(/Preview — nothing is written/)).toBeInTheDocument();
    await user.click(await screen.findByRole("button", { name: "Continue to confirmation" }));

    const restoreNow = await screen.findByRole("button", { name: /Restore now/ });
    expect(restoreNow).toBeDisabled();
    await user.type(screen.getByLabelText(/Type the application name/), "sho");
    await user.click(screen.getByRole("checkbox"));
    expect(restoreNow).toBeDisabled();
    await user.type(screen.getByLabelText(/Type the application name/), "p");
    expect(restoreNow).toBeEnabled();
    await user.click(restoreNow);

    await user.type(await screen.findByLabelText("Password"), "correct horse battery");
    await user.click(screen.getByRole("button", { name: "Confirm" }));
    expect(await screen.findByText("Restore completed")).toBeInTheDocument();

    const posts = calls.filter((c) => c.method === "POST" && c.path === "/api/apps/shop/operations").map((c) => c.body);
    expect(posts[0]).toMatchObject({ kind: "restore-preview", snapshot: "latest", overwrite: "never" });
    expect(posts.at(-1)).toMatchObject({ kind: "restore", confirm: "shop", overwrite: "never" });
    expect(posts.filter((b) => (b as { kind: string }).kind === "restore")).toHaveLength(2); // refused, then retried
  });

  it("is disabled when the server has no staging directory", async () => {
    const routes = baseRoutes();
    routes["GET /api/system"] = { body: { ...system, restore_staging: false } };
    renderApp("/restore", routes);
    expect(await screen.findByText("Restores are disabled on this server")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /Run preview/ })).not.toBeInTheDocument();
  });

  it.each([
    ["operator", false],
    ["admin", true],
  ] as const)("lets %s replace files: %s", async (role, allowed) => {
    const user = userEvent.setup();
    renderApp("/restore", restoreRoutes(role));
    await user.click(await screen.findByRole("button", { name: "Continue" }));
    await user.click(await screen.findByRole("button", { name: "Continue" }));
    const replace = await screen.findByRole("radio", { name: "Replace it" });
    expect(replace).toHaveProperty("disabled", !allowed);
    expect(screen.getByRole("radio", { name: /Never|Skip|Keep/i })).toBeChecked();
  });
});

describe("notifications", () => {
  it("marks one or all as read", async () => {
    const user = userEvent.setup();
    const routes = baseRoutes();
    routes["POST /api/notifications/read"] = { status: 204 };
    const { calls } = renderApp("/notifications", routes);
    await user.click(await screen.findByRole("button", { name: "Mark read" }));
    await user.click(screen.getAllByRole("button", { name: "Mark all read" }).at(-1)!);
    await waitFor(() => {
      const bodies = calls.filter((c) => c.path === "/api/notifications/read").map((c) => c.body);
      expect(bodies).toEqual([{ keys: ["op:20261225T020000Z-shop"] }, { all: true }]);
    });
  });
});
