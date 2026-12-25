import { screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import { baseRoutes, err, makeSession, renderApp, type Routes } from "./utils";

const signedOut = (): Routes => baseRoutes(null);

async function fillLogin(user: ReturnType<typeof userEvent.setup>, password = "correct horse battery") {
  await user.type(await screen.findByLabelText("Username"), "alice");
  await user.type(screen.getByLabelText("Password"), password);
  await user.click(screen.getByRole("button", { name: /sign in/i }));
}

describe("authentication flows", () => {
  it("redirects to login without a session, then signs in and returns", async () => {
    const user = userEvent.setup();
    const routes = signedOut();
    routes["POST /api/auth/login"] = { body: { session: makeSession("admin") } };
    const { router, calls } = renderApp("/history", routes);
    expect(await screen.findByRole("heading", { name: "Sign in" })).toBeInTheDocument();
    await fillLogin(user);
    await waitFor(() => expect(router.state.location.pathname).toBe("/history"));
    const login = calls.find((c) => c.path === "/api/auth/login")!;
    expect(login.body).toEqual({ username: "alice", password: "correct horse battery" });
    // The password never lands in a URL or in storage.
    expect(calls.some((c) => c.path.includes("correct"))).toBe(false);
    expect(JSON.stringify({ ...localStorage })).not.toContain("correct");
    expect(JSON.stringify({ ...sessionStorage })).not.toContain("csrf");
  });

  it("shows one generic message for invalid credentials", async () => {
    const user = userEvent.setup();
    const routes = signedOut();
    routes["POST /api/auth/login"] = err(401, "unauthenticated", "Incorrect username or password.");
    renderApp("/login", routes);
    await fillLogin(user, "wrong password!!");
    expect(await screen.findByText("Incorrect username or password.")).toBeInTheDocument();
    expect(screen.getByLabelText("Password")).toHaveValue("");
  });

  it("asks for the MFA code when required", async () => {
    const user = userEvent.setup();
    const routes = signedOut();
    routes["POST /api/auth/login"] = { body: { mfa_required: true } };
    let attempts = 0;
    routes["POST /api/auth/mfa"] = () => (++attempts === 1 ? err(401, "unauthenticated") : { body: { session: makeSession("admin") } });
    const { router } = renderApp("/login", routes);
    await fillLogin(user);
    const code = await screen.findByLabelText("Authentication code");
    await user.type(code, "000000");
    await user.click(screen.getByRole("button", { name: "Verify" }));
    expect(await screen.findByText(/That code is not valid/)).toBeInTheDocument();
    await user.type(screen.getByLabelText("Authentication code"), "123 456");
    await user.click(screen.getByRole("button", { name: "Verify" }));
    await waitFor(() => expect(router.state.location.pathname).toBe("/"));
  });

  it("tells the operator how to create the first administrator", async () => {
    const routes = signedOut();
    routes["GET /api/meta"] = { body: { product: "Vaultline Dashboard", version: "2.0.0", setup_required: true } };
    renderApp("/login", routes);
    expect(await screen.findByText(/vaultline-dashboard admin create/)).toBeInTheDocument();
  });

  it("goes back to login when a request answers 401", async () => {
    const routes = baseRoutes();
    routes["GET /api/notifications"] = err(401, "unauthenticated");
    const { router } = renderApp("/notifications", routes);
    await waitFor(() => expect(router.state.location.pathname).toBe("/login"));
  });

  it("forces the password change before anything else", async () => {
    const user = userEvent.setup();
    const routes = baseRoutes(makeSession("operator", { must_change_password: true }));
    let changed = false;
    routes["POST /api/account/password"] = () => {
      changed = true;
      return { status: 204 };
    };
    routes["GET /api/session"] = () => ({ body: makeSession("operator", { must_change_password: !changed }) });
    const { router, calls } = renderApp("/backups", routes);
    await waitFor(() => expect(router.state.location.pathname).toBe("/change-password"));
    await user.type(await screen.findByLabelText("Current password"), "temporary-password-1");
    await user.type(screen.getByLabelText("New password"), "short");
    await user.type(screen.getByLabelText(/Confirm/), "short");
    await user.click(screen.getByRole("button", { name: /change password/i }));
    expect(await screen.findByText(/at least 12 characters/i)).toBeInTheDocument();
    expect(calls.some((c) => c.path === "/api/account/password")).toBe(false);
    await user.clear(screen.getByLabelText("New password"));
    await user.clear(screen.getByLabelText(/Confirm/));
    await user.type(screen.getByLabelText("New password"), "a much longer passphrase");
    await user.type(screen.getByLabelText(/Confirm/), "a much longer passphrase");
    await user.click(screen.getByRole("button", { name: /change password/i }));
    await waitFor(() => expect(router.state.location.pathname).toBe("/"));
    const post = calls.find((c) => c.path === "/api/account/password")!;
    expect(post.headers.get("X-CSRF-Token")).toBe("csrf-test-token");
  });

  it("switches to the password change when the server demands it (403)", async () => {
    const routes = baseRoutes();
    routes["GET /api/notifications"] = err(403, "password-change-required");
    const { router } = renderApp("/notifications", routes);
    await waitFor(() => expect(router.state.location.pathname).toBe("/change-password"));
  });

  it("re-authenticates and retries a sensitive action", async () => {
    const user = userEvent.setup();
    const routes = baseRoutes();
    let puts = 0;
    routes["PUT /api/settings"] = ({ body }) => (++puts === 1 ? err(403, "reauth-required") : { body });
    routes["POST /api/auth/reauth"] = { body: { reauth_until: "2026-12-25T16:00:00Z" } };
    const { calls } = renderApp("/settings/security", routes);
    await user.click(await screen.findByRole("button", { name: "Save settings" }));
    const dialog = await screen.findByRole("dialog", { name: /Confirm it is you/ });
    expect(dialog).toBeInTheDocument();
    await user.type(screen.getByLabelText("Password"), "correct horse battery");
    await user.click(screen.getByRole("button", { name: /confirm/i }));
    expect(await screen.findByText(/Settings saved/)).toBeInTheDocument();
    expect(puts).toBe(2);
    expect(calls.find((c) => c.path === "/api/auth/reauth")?.body).toEqual({ password: "correct horse battery" });
  });

  it("sends an administrator who must enroll MFA to enrollment, and keeps the recovery codes on screen", async () => {
    const user = userEvent.setup();
    const routes = baseRoutes();
    let enabled = false;
    routes["GET /api/session"] = () => ({
      body: { ...makeSession("admin", { mfa_enabled: enabled }), mfa_enrollment_required: !enabled },
    });
    routes["POST /api/account/mfa/setup"] = {
      body: { secret: "JBSWY3DPEHPK3PXP", otpauth_uri: "otpauth://totp/Vaultline:alice?secret=JBSWY3DPEHPK3PXP" },
    };
    routes["POST /api/account/mfa/enable"] = () => {
      enabled = true;
      return { body: { recovery_codes: ["aaaaa-bbbbb", "ccccc-ddddd"] } };
    };
    const { router, calls } = renderApp("/backups", routes);
    await waitFor(() => expect(router.state.location.pathname).toBe("/enroll-mfa"));
    expect(await screen.findByRole("button", { name: "Continue to the dashboard" })).toBeDisabled();
    await user.click(await screen.findByRole("button", { name: /Set up two-factor authentication/ }));
    await user.type(await screen.findByLabelText("Code from the app"), "123456");
    await user.click(screen.getByRole("button", { name: /turn on|enable|verify/i }));
    expect(await screen.findByText("aaaaa-bbbbb")).toBeInTheDocument();
    expect(router.state.location.pathname).toBe("/enroll-mfa");
    await waitFor(() => expect(screen.getByRole("button", { name: "Continue to the dashboard" })).toBeEnabled());
    await user.click(screen.getByRole("button", { name: "Continue to the dashboard" }));
    await waitFor(() => expect(router.state.location.pathname).toBe("/"));
    expect(calls.find((c) => c.path === "/api/account/mfa/enable")?.body).toEqual({ code: "123456" });
  });
});
