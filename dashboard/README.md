# Vaultline Dashboard

The optional web dashboard for `vaultline serve`: user accounts with
roles, server-side sessions, optional TOTP, and pages for status,
backups, snapshots, restores, verification, retention and history.

Vaultline never needs it. Removing it leaves the CLI, its configuration,
its state and its repositories untouched.

- Installation, configuration, bootstrap, upgrade and removal:
  [docs/dashboard.md](https://github.com/bloopdex/vaultline/blob/master/docs/dashboard.md)
- Design: ADR-015 (`docs/adr/015-dashboard-2-accounts-and-server.md`)
- API: `docs/dashboard-2/API.md`

Source layout: `crates/vaultline-dashboard` (the Rust server) and
`dashboard/web` (the React web app it serves).
