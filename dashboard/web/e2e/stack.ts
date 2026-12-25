// Starts the real stack for the browser tests: `vaultline serve` with a
// local repository, `vaultline-dashboard serve` with the built web app
// (dist/), and three accounts created with `admin create`.
//
//   VAULTLINE_BIN=… VAULTLINE_DASHBOARD_BIN=… npx playwright test
//
// restic must be on PATH. Run `npm run build` first.
import { spawn, spawnSync, type ChildProcess } from "node:child_process";
import { mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";

export const PORT = Number(process.env.E2E_PORT ?? 18090);
export const PASSWORDS = {
  admin: "e2e admin passphrase 1",
  operator: "e2e operator passphrase 2",
  viewer: "e2e viewer passphrase 3",
};

function need(name: string): string {
  const v = process.env[name];
  if (!v) throw new Error(`${name} must name the binary to test`);
  return v;
}

function waitFor(child: ChildProcess, marker: RegExp, what: string): Promise<string> {
  return new Promise((resolve, reject) => {
    let seen = "";
    const timer = setTimeout(() => reject(new Error(`${what} did not start: ${seen}`)), 30_000);
    const on = (chunk: Buffer) => {
      seen += chunk.toString();
      const m = seen.match(marker);
      if (m) {
        clearTimeout(timer);
        resolve(m[0]);
      }
    };
    child.stdout?.on("data", on);
    child.stderr?.on("data", on);
    child.on("exit", (code) => reject(new Error(`${what} exited with ${code}: ${seen}`)));
  });
}

export default async function globalSetup() {
  const vaultline = need("VAULTLINE_BIN");
  const dashboard = need("VAULTLINE_DASHBOARD_BIN");
  const web = path.resolve(import.meta.dirname, "..", "dist");
  const work = mkdtempSync(path.join(tmpdir(), "vaultline-e2e-"));
  const yaml = (p: string) => JSON.stringify(p.replaceAll("\\", "/"));
  mkdirSync(path.join(work, "uploads"));
  writeFileSync(path.join(work, "uploads", "photo.txt"), "photo\n");
  writeFileSync(
    path.join(work, "shop.yml"),
    `version: 2
application:
  name: shop
  sources:
    files:
      - name: uploads
        paths: [${yaml(path.join(work, "uploads"))}]
  storage:
    kind: local
    path: ${yaml(path.join(work, "repo"))}
    password_env: VAULTLINE_E2E_PASSWORD
  policies:
    - name: nightly
      schedule: "0 3 * * *"
      retention: { keep_last: 3 }
      verification: { level: 1 }
  restore:
    steps:
      - restore_files: { source: uploads, target: ${yaml(path.join(work, "restored", "uploads"))} }
`,
  );
  const env = { ...process.env, VAULTLINE_STATE_DIR: path.join(work, "state"), VAULTLINE_E2E_PASSWORD: "e2e-repo-password" };
  // The repository exists before the dashboard is used (the dashboard never initializes one).
  const init = spawnSync(vaultline, ["backup", "run", "--config", path.join(work, "shop.yml"), "--json"], { env });
  if (init.status !== 0) throw new Error(`the first backup failed: ${init.stdout}${init.stderr}`);

  const serve = spawn(vaultline, ["serve", "--config", path.join(work, "shop.yml")], { env });
  await waitFor(serve, /listening on http:\/\/127\.0\.0\.1:8737/, "vaultline serve");
  const token = readFileSync(path.join(work, "state", "api-token"), "utf8").trim();
  writeFileSync(path.join(work, "e2e-token"), token);

  const data = path.join(work, "dashboard-data");
  const admin = (args: string[], input = "") => {
    const r = spawnSync(dashboard, ["--data-dir", data, "admin", ...args], { input });
    if (r.status !== 0) throw new Error(`admin ${args.join(" ")}: ${r.stderr}`);
  };
  admin(["create", "--username", "alice", "--role", "admin"], `${PASSWORDS.admin}\n`);
  admin(["create", "--username", "oscar", "--role", "operator"], `${PASSWORDS.operator}\n`);
  admin(["create", "--username", "vera", "--role", "viewer"], `${PASSWORDS.viewer}\n`);

  const dash = spawn(
    dashboard,
    [
      "--data-dir", data,
      "serve",
      "--listen", `127.0.0.1:${PORT}`,
      "--public-host", `127.0.0.1:${PORT}`,
      "--api-token-file", path.join(work, "e2e-token"),
      "--restore-staging", path.join(work, "staging"),
      "--web-dir", web,
    ],
    { env: { ...process.env } },
  );
  await waitFor(dash, /listening on http:\/\//, "vaultline-dashboard");

  process.env.E2E_BASE_URL = `http://127.0.0.1:${PORT}`;
  process.env.E2E_TOKEN = token;
  process.env.E2E_WORK = work;
  return async () => {
    const gone = (c: ChildProcess) => new Promise((r) => (c.exitCode !== null ? r(null) : c.once("exit", r)));
    dash.kill();
    serve.kill();
    await Promise.all([gone(dash), gone(serve)]);
    try {
      rmSync(work, { recursive: true, force: true, maxRetries: 10, retryDelay: 500 });
    } catch (e) {
      // Windows can hold a just-closed file a little longer; the directory is only test data.
      console.warn(`could not remove ${work}: ${e}`);
    }
  };
}
