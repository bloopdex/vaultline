# Install

Vaultline is one binary. It runs restic, and the dump tools of the
databases you declare. This page covers the release files, the
installers, what else the host needs, upgrading and removal.

> **3.0 is not released yet.** The newest release is 2.0.3, and the
> installers install 2.0.3 unless you name another version. The 3.0
> behavior these docs describe needs a build from source
> ([Build from source](#build-from-source)) until 3.0.0 is published.

## Platforms

| Platform | Release binary | Tested in CI |
|---|---|---|
| Linux x86_64 | `vaultline-<version>-x86_64-unknown-linux-musl`, a static musl build that needs no particular libc | yes: the test suite on Ubuntu, with every Docker-gated test included |
| Windows x86_64 | `vaultline-<version>-x86_64-pc-windows-msvc.exe` | yes: the test suite on Windows, except the tests that need Linux containers ([testing.md](testing.md)) |
| macOS | none | no |

Nothing builds or tests Vaultline on macOS: there is no release binary
and no CI job. One known difference on other unix systems is in
[limitations.md](limitations.md#lock-start-time-verification-degrades-on-non-linux-unix).

The product targets Linux servers. `timer install` works on Linux only;
on other platforms use `timer generate` or `schedule run`
([scheduling.md](scheduling.md)).

## Release files

Each release, built by the tag-driven release workflow, holds:

| File | What it is |
|---|---|
| `vaultline-<version>-x86_64-unknown-linux-musl` | the Linux binary |
| `vaultline-<version>-x86_64-pc-windows-msvc.exe` | the Windows binary |
| `SHA256SUMS` | the SHA-256 of both binaries |
| `install.sh`, `install.ps1` | the installers |

Before a release is published, each binary is smoke-tested: `vaultline
version`, then `init` and `validate` on a fresh template. The release
procedure is [release/RELEASE-CHECKLIST.md](release/RELEASE-CHECKLIST.md).

## The installers

Linux:

```sh
sh install.sh            # 2.0.3
sh install.sh 2.0.3      # a named version
```

`install.sh` downloads `SHA256SUMS` and the binary for that version,
checks the binary's SHA-256 against its line in `SHA256SUMS`, and
copies it to `~/.local/bin/vaultline`. It then runs `vaultline
version`. Make sure `~/.local/bin` is on your `PATH`.
`VAULTLINE_RELEASES_BASE` replaces the download base URL, for a mirror.

Windows:

```powershell
powershell -ExecutionPolicy Bypass -File install.ps1
powershell -ExecutionPolicy Bypass -File install.ps1 -Version 2.0.3
```

`install.ps1` does the same and installs
`%LOCALAPPDATA%\Programs\vaultline\vaultline.exe`. Add that directory
to your `PATH`. `-ReleaseBase` replaces the download base URL.

A checksum mismatch stops both installers before anything is
installed.

### Checking a download by hand

```sh
grep "  vaultline-2.0.3-x86_64-unknown-linux-musl$" SHA256SUMS | sha256sum -c -
```

```powershell
(Get-FileHash -Algorithm SHA256 vaultline-2.0.3-x86_64-pc-windows-msvc.exe).Hash.ToLower()
# compare with the line for that file in SHA256SUMS
```

## Build from source

```sh
cargo build --release
# the binary: target/release/vaultline
```

CI builds with the current stable Rust toolchain.

## What the host needs

| Tool | Needed for | How Vaultline finds it |
|---|---|---|
| restic 0.17.1 or newer | every command that touches a repository | `VAULTLINE_RESTIC_BIN`, else `PATH` |
| rclone | `kind: ftp` storage only | `VAULTLINE_RCLONE_BIN`, else `PATH` |
| `pg_dump`, `pg_restore` | PostgreSQL databases | `VAULTLINE_PGDUMP`, `VAULTLINE_PGRESTORE`, else `PATH` |
| `mysqldump`, `mysql` | MySQL and MariaDB databases | `VAULTLINE_MYSQLDUMP`, `VAULTLINE_MYSQL`, else `PATH` |
| `sqlite3` | SQLite databases (backup, L5 verification) | `VAULTLINE_SQLITE3`, else `PATH` |
| git, docker, ssh | git sources, Docker volumes, sftp storage | `PATH` |

restic below 0.17.1 is refused with exit 8. Ubuntu 24.04's `apt install
restic` gives 0.16.4, which is too old; see
[restic-compatibility.md](restic-compatibility.md). The full tool table
is in [cli.md](cli.md#engine-and-tool-requirements).

`vaultline doctor` checks this for one configuration. It reports restic
and its version, and one `tool:<name>` check for the dump tool of each
database kind declared (`pg_dump`, `mysqldump` or `sqlite3`) and for
rclone when the storage is `ftp`. A missing tool is an error, and
`doctor` exits 1 ([health.md](health.md#doctor-checks)).

## The dashboard image (optional)

The dashboard is a separate container image,
`ghcr.io/bloopdex/vaultline-dashboard`, published by the same release
workflow. The CLI does not need it. See [dashboard.md](dashboard.md).

## Upgrading from 2.x

Replace the binary. 3.0 reads a 2.x configuration and state unchanged.
Check restic first: 3.0 needs 0.17.1 or newer. The steps, and how to
roll back, are in [migration-3.0.md](migration-3.0.md).

## Uninstalling

Vaultline keeps these files. Remove the ones you no longer want.

| What | Where |
|---|---|
| the binary | `~/.local/bin/vaultline`, or `%LOCALAPPDATA%\Programs\vaultline\vaultline.exe` |
| the configuration | where you keep it (`vaultline.yml`), and `vaultline.yml.v1.bak` after `config migrate --write` |
| the state directory | `VAULTLINE_STATE_DIR`, else `~/.local/share/vaultline` on Linux and `%LOCALAPPDATA%\vaultline` on Windows. It holds `state.json`, `state.json.v1.bak` after an upgrade, `history/`, the lock file and the dashboard's `api-token` |
| systemd units | `/etc/systemd/system/vaultline-<app>[-<policy>][-verify].service` and `.timer`, from `timer install` |
| unit secrets | `/etc/vaultline/<app>.env`, and `/etc/credstore/<id>` for systemd credentials |

To remove the timers:

```sh
sudo systemctl disable --now vaultline-shop.timer vaultline-shop-verify.timer
sudo rm /etc/systemd/system/vaultline-shop.{service,timer} \
        /etc/systemd/system/vaultline-shop-verify.{service,timer}
sudo systemctl daemon-reload
```

The repository is not touched by any of this. Your snapshots stay in
it, encrypted with the repository password. Deleting the state
directory loses the verification levels it recorded; `vaultline state
rebuild` records the 3.0 snapshots again from the repository
([cli.md](cli.md#vaultline-state-rebuild)).
