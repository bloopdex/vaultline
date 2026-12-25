// Browser tests against the real stack started by stack.ts.
import { createHmac } from "node:crypto";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { expect, test, type Page } from "@playwright/test";
import { PASSWORDS } from "./stack";

const APP = "shop";

/** Every CSP violation the page reports, collected before any script runs. */
async function watchCsp(page: Page) {
  await page.addInitScript(() => {
    const w = window as unknown as { __csp: string[] };
    w.__csp = [];
    document.addEventListener("securitypolicyviolation", (e) => w.__csp.push(`${e.violatedDirective} ${e.blockedURI}`));
  });
}
const cspViolations = (page: Page) => page.evaluate(() => (window as unknown as { __csp: string[] }).__csp);

async function signIn(page: Page, username: string, password: string, expect_: "in" | "fails" | "mfa" = "in") {
  await page.goto("/login");
  await page.getByLabel("Username").fill(username);
  await page.getByLabel("Password").fill(password);
  await page.getByRole("button", { name: "Sign in" }).click();
  if (expect_ === "in") await expect(page.getByRole("heading", { level: 1, name: "Overview" })).toBeVisible();
  if (expect_ === "fails") await expect(page.getByText("Incorrect username or password.")).toBeVisible();
  if (expect_ === "mfa") await expect(page.getByLabel("Authentication code")).toBeVisible();
}

function totp(secretB32: string, at = Date.now()): string {
  const alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
  let bits = "";
  for (const c of secretB32.replace(/=+$/, "")) bits += alphabet.indexOf(c).toString(2).padStart(5, "0");
  const key = Buffer.from(bits.match(/.{8}/g)!.map((b) => parseInt(b, 2)));
  const counter = Buffer.alloc(8);
  counter.writeBigUInt64BE(BigInt(Math.floor(at / 1000 / 30)));
  const h = createHmac("sha1", key).update(counter).digest();
  const o = h[h.length - 1]! & 0xf;
  return ((h.readUInt32BE(o) & 0x7fffffff) % 1_000_000).toString().padStart(6, "0");
}

test.beforeEach(async ({ page }) => watchCsp(page));

test("a wrong password gets the generic answer; the session cookie is not readable by scripts", async ({ page, context }) => {
  await signIn(page, "alice", "not the password at all", "fails");
  await signIn(page, "nobody-here", "not the password at all", "fails");

  await signIn(page, "alice", PASSWORDS.admin);
  await expect(page.getByRole("heading", { level: 1, name: "Overview" })).toBeVisible();
  const cookies = await context.cookies();
  const session = cookies.find((c) => c.name === "__Host-vaultline_session");
  expect(session?.httpOnly).toBe(true);
  expect(session?.sameSite).toBe("Strict");
  const exposed = await page.evaluate(
    () => document.cookie + JSON.stringify({ ...localStorage }) + JSON.stringify({ ...sessionStorage }) + document.documentElement.outerHTML,
  );
  expect(exposed).not.toContain(process.env.E2E_TOKEN!);
  expect(exposed).not.toContain(session!.value);
  expect(exposed).not.toContain(PASSWORDS.admin);
  expect(await cspViolations(page)).toEqual([]);
});

test("every page renders for an administrator without a CSP violation", async ({ page }) => {
  await signIn(page, "alice", PASSWORDS.admin);
  await expect(page.getByRole("heading", { level: 1, name: "Overview" })).toBeVisible();
  for (const [route, heading] of [
    ["/apps", "Applications"],
    [`/apps/${APP}`, APP],
    ["/backups", "Backups"],
    ["/snapshots", "Snapshots"],
    ["/restore", "Restore"],
    ["/verification", "Verification"],
    ["/retention", "Retention"],
    ["/history", "History"],
    ["/notifications", "Notifications"],
    ["/diagnostics", "Diagnostics"],
    ["/settings/account", "Settings"],
    ["/settings/users", "Settings"],
    ["/settings/audit", "Settings"],
  ] as const) {
    await page.goto(route);
    await expect(page.getByRole("heading", { level: 1, name: heading })).toBeVisible();
  }
  await expect(page.getByText("login.failure").first()).toBeVisible();
  expect(await cspViolations(page)).toEqual([]);
});

test("an operator runs a backup that the history shows", async ({ page }) => {
  await signIn(page, "oscar", PASSWORDS.operator);
  await page.goto("/backups");
  await page.getByRole("button", { name: "Start backup" }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Start backup" }).click();
  await expect(page.getByText("Backup started.")).toBeVisible();
  const history = page.getByRole("table", { name: "Backup history" });
  await expect(history.getByRole("row")).toHaveCount(3, { timeout: 60_000 }); // header + the setup backup + this one
  expect(await cspViolations(page)).toEqual([]);
});

test("an administrator previews and restores with confirmation and re-authentication", async ({ page }) => {
  await signIn(page, "alice", PASSWORDS.admin);
  await page.goto("/restore");
  await page.getByRole("button", { name: "Continue" }).click(); // application
  await page.getByRole("button", { name: "Continue" }).click(); // snapshot
  await page.getByRole("button", { name: "Continue" }).click(); // scope
  await page.getByRole("button", { name: /Run preview/ }).click();
  await expect(page.getByText(/Preview — nothing is written/)).toBeVisible({ timeout: 60_000 });
  await page.getByRole("button", { name: "Continue to confirmation" }).click();
  const restoreNow = page.getByRole("button", { name: /Restore now/ });
  await page.getByLabel(/Type the application name/).fill("sho");
  await page.getByRole("checkbox").check();
  await expect(restoreNow).toBeDisabled();
  await page.getByLabel(/Type the application name/).fill(APP);
  await restoreNow.click();
  await page.getByRole("dialog").getByLabel("Password").fill(PASSWORDS.admin);
  await page.getByRole("dialog").getByRole("button", { name: "Confirm" }).click();
  await expect(page.getByText("Restore completed")).toBeVisible({ timeout: 60_000 });
  const restored = readFileSync(`${process.env.E2E_WORK}/restored/uploads/photo.txt`, "utf8");
  expect(restored).toBe("photo\n");
  expect(await cspViolations(page)).toEqual([]);
});

test("a viewer sees no actions and the server refuses them anyway", async ({ page }) => {
  await signIn(page, "vera", PASSWORDS.viewer);
  await page.goto("/backups");
  await expect(page.getByRole("heading", { level: 1, name: "Backups" })).toBeVisible();
  await expect(page.getByRole("button", { name: "Start backup" })).toHaveCount(0);
  const csrf = await page.request.get("/api/session").then((r) => r.json()).then((s) => s.csrf_token as string);
  const r = await page.request.post(`/api/apps/${APP}/operations`, {
    data: { kind: "backup" },
    headers: { "X-CSRF-Token": csrf, Origin: process.env.E2E_BASE_URL! },
  });
  expect(r.status()).toBe(403);
  await page.goto("/settings/users");
  await expect(page.getByText("You do not have access to this section")).toBeVisible();
});

test("two-factor authentication: enroll, then sign in with a code", async ({ page, context }) => {
  await signIn(page, "oscar", PASSWORDS.operator);
  await page.goto("/settings/account");
  await page.getByRole("button", { name: /Set up two-factor authentication/ }).click();
  const secret = (await page.locator("p.font-mono").first().textContent())!.trim();
  await page.getByLabel("Code from the app").fill(totp(secret));
  await page.getByRole("button", { name: "Enable" }).click();
  await expect(page.getByRole("list", { name: "Recovery codes" })).toBeVisible();
  await context.clearCookies();
  await signIn(page, "oscar", PASSWORDS.operator, "mfa");
  await page.getByLabel("Authentication code").fill(totp(secret, Date.now() + 30_000)); // the next step: the last one is used
  await page.getByRole("button", { name: "Verify" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Overview" })).toBeVisible();
  expect(await cspViolations(page)).toEqual([]);
});

test("a phone-sized screen has a working menu and no sideways scrolling", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await signIn(page, "alice", PASSWORDS.admin);
  await expect(page.getByRole("heading", { level: 1, name: "Overview" })).toBeVisible();
  for (const route of ["/", "/backups", "/restore", "/history", "/settings/account"]) {
    await page.goto(route);
    await page.waitForLoadState("networkidle");
    const { extra, wide } = await page.evaluate(() => {
      const limit = document.documentElement.clientWidth;
      const wide = [...document.querySelectorAll("body *")]
        .filter((e) => e.getBoundingClientRect().right > limit + 1)
        // Only what is not inside a scroll or clip container: that is what widens the page.
        .filter((e) => {
          for (let p = e.parentElement; p && p !== document.body; p = p.parentElement)
            if (getComputedStyle(p).overflowX !== "visible") return false;
          return true;
        })
        .slice(0, 5)
        .map((e) => `${e.tagName.toLowerCase()}.${String(e.className).slice(0, 60)} right=${Math.round(e.getBoundingClientRect().right)}`);
      return { extra: document.documentElement.scrollWidth - limit, wide };
    });
    expect(extra, `${route} scrolls sideways: ${wide.join("; ")}`).toBeLessThanOrEqual(0);
  }
  await page.getByRole("button", { name: "Open navigation" }).click();
  await page.getByRole("dialog").getByRole("link", { name: "History" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "History" })).toBeVisible();
});

test.describe("accessibility (axe)", () => {
  // axe is injected as a script, which the page's CSP would rightly refuse.
  test.use({ bypassCSP: true });
  const axeSource = readFileSync(createRequire(import.meta.url).resolve("axe-core/axe.min.js"), "utf8");

  for (const theme of ["light", "dark"] as const) {
    test(`login, overview, backups and restore have no serious violations (${theme})`, async ({ page }) => {
      await page.emulateMedia({ colorScheme: theme });
      const check = async (label: string) => {
        await page.waitForLoadState("networkidle");
        await page.addScriptTag({ content: axeSource });
        const result = await page.evaluate(async () => {
          const axe = (window as unknown as { axe: { run(): Promise<{ violations: { id: string; impact: string; nodes: unknown[] }[] }> } }).axe;
          return (await axe.run()).violations
            .filter((v) => v.impact === "serious" || v.impact === "critical")
            .map((v) => `${v.id}: ${JSON.stringify(v.nodes.map((n) => (n as { html: string }).html.slice(0, 160)))}`);
        });
        expect(result, label).toEqual([]);
      };
      await page.goto("/login");
      await check("login");
      await signIn(page, "alice", PASSWORDS.admin);
      await expect(page.getByRole("heading", { level: 1, name: "Overview" })).toBeVisible();
      await check("overview");
      for (const route of ["/backups", "/restore", "/settings/account"]) {
        await page.goto(route);
        await check(route);
      }
    });
  }
});
