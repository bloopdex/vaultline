import { describe, expect, it, vi } from "vitest";
import { ApiError, api, setAuthErrorListener, setCsrfToken } from "../lib/api";
import { bytes, duration, nextOccurrence, relativeTime } from "../lib/format";
import { passwordProblem } from "../lib/password";
import { levelNumber, opTone, sortOps, worstState } from "../lib/domain";
import { toCsv } from "../pages/History";
import { err, mockApi } from "./utils";

describe("api client", () => {
  it("sends the CSRF token on writes only, and never puts it in the URL", async () => {
    const { calls } = mockApi({ "GET /api/apps": { body: { apps: [] } }, "POST /api/notifications/read": { status: 204 } });
    setCsrfToken("tok-123");
    await api("/apps");
    await api("/notifications/read", { method: "POST", body: { all: true } });
    expect(calls[0]!.headers.get("X-CSRF-Token")).toBeNull();
    expect(calls[1]!.headers.get("X-CSRF-Token")).toBe("tok-123");
    expect(calls.every((c) => !c.path.includes("tok-123"))).toBe(true);
    setCsrfToken(null);
  });

  it("turns the error body into an ApiError and notifies on 401 unless quiet", async () => {
    mockApi({ "GET /api/system": err(401, "unauthenticated", "Sign in again.") });
    const listener = vi.fn();
    setAuthErrorListener(listener);
    await expect(api("/system")).rejects.toMatchObject({ status: 401, code: "unauthenticated", message: "Sign in again." });
    await expect(api("/system", { quiet: true })).rejects.toBeInstanceOf(ApiError);
    expect(listener).toHaveBeenCalledTimes(1);
    setAuthErrorListener(null);
  });

  it("reports an unreachable server as a network error", async () => {
    vi.stubGlobal("fetch", vi.fn(async () => Promise.reject(new TypeError("Failed to fetch"))));
    await expect(api("/system")).rejects.toMatchObject({ status: 0, code: "network" });
  });
});

describe("password rules", () => {
  it.each([
    ["", "Use at least 12 characters."],
    ["elevenchars", "Use at least 12 characters."],
    ["x".repeat(257), "Use at most 256 characters."],
    ["AliceTheAdmin", "The password cannot be your username."],
  ])("rejects %j", (pw, message) => {
    expect(passwordProblem(pw, "alicetheadmin")).toBe(message);
  });
  it("accepts 12 and 256 characters", () => {
    expect(passwordProblem("twelve chars", "alice")).toBeNull();
    expect(passwordProblem("y".repeat(256), "alice")).toBeNull();
  });
});

describe("formatting", () => {
  it("never formats a missing value as zero", () => {
    expect(bytes(null)).not.toMatch(/^0/);
    expect(duration(undefined)).not.toMatch(/^0/);
    expect(relativeTime(null)).not.toMatch(/0/);
  });
  it("formats durations and sizes for people", () => {
    expect(duration(1500)).toMatch(/1(\.5)?\s?s/);
    expect(duration(3_726_000)).toMatch(/1\s?h/);
    expect(bytes(1_500_000)).toMatch(/1\.5\s?MB/);
  });
  it("reads relative times", () => {
    const now = Date.parse("2026-12-25T12:00:00Z");
    expect(relativeTime("2026-12-25T11:55:00Z", now)).toMatch(/5 min/);
    expect(relativeTime("2026-12-23T12:00:00Z", now)).toMatch(/2 days/);
  });
  it("extracts the next occurrence from Vaultline's schedule text", () => {
    expect(nextOccurrence('"30 2 * * *" — next occurrence 2026-12-26T02:30:00+00:00')).toBe("2026-12-26T02:30:00+00:00");
    expect(nextOccurrence("no schedule")).toBeNull();
  });
});

describe("domain rules", () => {
  it("takes the worst health state, unknown when nothing is known", () => {
    expect(worstState(["ok", "warn", "ok"])).toBe("warn");
    expect(worstState(["ok", "fail", "warn"])).toBe("fail");
    expect(worstState([])).toBe("unknown");
  });
  it("reads verification levels", () => {
    expect(levelNumber("L3")).toBe(3);
    expect(levelNumber(5)).toBe(5);
    expect(levelNumber(null)).toBeNull();
  });
  it("does not paint partial or interrupted runs green", () => {
    expect(opTone("success")).toBe("ok");
    expect(opTone("partial")).not.toBe("ok");
    expect(opTone("interrupted")).not.toBe("ok");
  });
  it("sorts newest first", () => {
    const ops = sortOps([
      { op: "a", kind: "backup", status: "success", started_at: "2026-12-24T00:00:00Z" },
      { op: "b", kind: "backup", status: "success", started_at: "2026-12-25T00:00:00Z" },
    ]);
    expect(ops.map((o) => o.op)).toEqual(["b", "a"]);
  });
});

describe("history export", () => {
  it("quotes every cell and neutralises spreadsheet formulas", () => {
    const csv = toCsv([
      { app: "shop", op: "x", kind: "backup", status: "failed", message: '=HYPERLINK("evil") "quoted"', snapshot_ids: ["s1", "s2"] },
    ]);
    const [header, row] = csv.split("\n");
    expect(header).toMatch(/^app,op,kind,status/);
    expect(row).toContain(`"'=HYPERLINK(""evil"") ""quoted"""`);
    expect(row).toContain('"s1 s2"');
  });
});
