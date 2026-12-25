# Scheduling

Vaultline has no daemon. Each policy declares when it backs up and when
it is verified, and something else starts Vaultline at those times:
systemd timers that Vaultline generates, or `vaultline schedule run`
from cron or any other scheduler. This page is a guide; the command
details are in [cli.md](cli.md#vaultline-timer-generate--vaultline-timer-install)
and the policy fields in [policies.md](policies.md).

## Declaring schedules

```yaml
  policies:
    - name: nightly
      schedule: "30 2 * * *"            # backup run, 02:30 UTC daily
      retention: { keep_daily: 14 }
      verification:
        level: 3
        schedule: "0 4 * * 0"           # backup verify latest, Sundays 04:00 UTC
```

- Both are 5-field cron expressions: minute, hour, day of month, month,
  day of week.
- **Every schedule is in UTC**, whatever the host's time zone. A
  daylight-saving change moves nothing.
- Day of week: `0` and `7` are Sunday, `1` is Monday, `1-5` is Monday
  to Friday. Names `sun`–`sat` work too. Before 2.0.1 numbers were read
  differently, so re-check numeric weekdays written for an older
  version.
- An expression that restricts both day of month and day of week is
  refused, because cron and systemd disagree on what it means.
- A policy without `schedule` is never run by a schedule, and never
  counts as late.

The validation rules are in
[config.md](config.md#validation-rules-all-applied-all-reported).

## systemd timers

```sh
vaultline timer generate --config /etc/vaultline/shop.yml --out ./units   # write, to review
sudo vaultline timer install --config /etc/vaultline/shop.yml             # install and enable
sudo vaultline timer install --config /etc/vaultline/shop.yml --now       # ... and start
```

`generate` writes the unit files on any platform. `install` writes them
into `/etc/systemd/system`, runs `systemctl daemon-reload`, and enables
the timers. It works on Linux only, and it starts nothing unless you
pass `--now`. A definition with no schedule at all is an error: there
is nothing to schedule.

For each schedule there is one service and one timer:

| Configuration | Units | The service runs |
|---|---|---|
| one policy, `schedule` | `vaultline-<app>.service`, `.timer` | `vaultline backup run --config <path>` |
| one policy, `verification.schedule` | `vaultline-<app>-verify.service`, `.timer` | `vaultline backup verify latest --config <path>` |
| several policies | `vaultline-<app>-<policy>` and `vaultline-<app>-<policy>-verify` | the same, with `--policy <policy>` |

What the units contain:

- `OnCalendar=` is the cron expression translated, with an explicit
  `UTC` zone, so the timer fires at the same instant `schedule run`
  would. A cron expression that `OnCalendar` cannot express is refused
  (validation warns about it first).
- `Persistent=true`: a run missed while the host was down runs when it
  comes back.
- `ExecStart=` names the absolute path of the `vaultline` binary that
  wrote the unit, and the absolute path of the configuration. If you
  move either, install the units again.
- The services are `Type=oneshot` and have no `User=` line, so systemd
  runs them as root.

Two policies whose unit names would collide (`x` next to `x-verify`)
are refused; rename one. An existing unit that belongs to another
application or job is never overwritten.

### Secrets in units

A systemd service does not see the variables you exported in your
shell. The units never contain a secret. Instead:

- **`EnvironmentFile=-/etc/vaultline/<app>.env`.** Each service reads
  this root-only file of `KEY=value` lines. `timer generate` and
  `timer install` print the variable names it must define. The `-`
  means a missing file does not stop the service; Vaultline then fails
  with the name of the unset variable (exit 6).
- **`LoadCredential=<id>`.** A secret read from a systemd credential
  (`password_credential: <id>` and the like) adds this line to each
  service. With systemd 250 and newer, put the credential in
  `/etc/credstore/<id>`. On 247 to 249, add the path to the line.

The details are in [credentials.md](credentials.md#systemd), and a full
walkthrough in [vps.md](vps.md#7-schedule--systemd-timers).

`vaultline doctor` checks installed units on Linux: whether each unit
still matches what `timer install` would write now, and whether the
env file exists, is closed to group and others, and defines every
secret
([health.md](health.md#doctor-checks)). After changing a schedule or a
policy, run `timer install` again.

## `vaultline schedule run`

```sh
vaultline schedule run --config /etc/vaultline/shop.yml
```

For hosts without systemd. Call it often (every few minutes from cron).
Each call runs what is due and says what ran and why:

- a **backup** is due when the policy's `schedule` has a time after the
  policy's newest snapshot that has already arrived. With no snapshot,
  it is due at once;
- a **verification** is due when `verification.schedule` has a time
  after the last scheduled verification that has already arrived, and a
  snapshot exists. It runs `backup verify latest`.

The verification attempt time is recorded before the verification runs,
so a failing verification does not run again on every call. A manual
`backup run` or `backup verify` does not move these anchors.

With several policies, each policy is checked on its own schedules and
its own anchors, and the due jobs run one policy after another with
`--policy <name>`. A failing policy does not stop the others; when some
policies failed and others did not, the run exits 3. The `--json` document is in
[cli.md](cli.md#vaultline-schedule-run).

`schedule run` reads the secrets from its own environment, like every
command. Under cron, export them in the job or use a file, credential
or command source ([credentials.md](credentials.md)).

## Missed runs

`vaultline status` counts, per policy, the scheduled backup times
between the end of the last backup that made a snapshot and 15 minutes
ago. One missed time is WARN, two or more FAIL. A scheduled run that
failed counts as missed, because it made no backup. An overdue
scheduled verification is WARN. The full rules are in
[health.md](health.md#missed-runs).

## Time limits and retries

A scheduled run is a normal `backup run` or `backup verify`. The
policy's `timeout`, `retry` and hooks apply to it as to a manual run
([execution.md](execution.md)). Stopping a service sends SIGTERM:
Vaultline stops its program, cleans up, records `interrupted` and
exits 130.
