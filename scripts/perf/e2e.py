"""Phase 9 performance: backup overhead vs 2.0.3 and raw restic,
state rebuild time per snapshot, status latency. Real restic, local repos.
Usage: python scripts/perf/e2e.py <v3 exe> <v2 exe> <restic exe> <workdir>"""
import json, os, random, statistics, subprocess, sys, time
from pathlib import Path

V3, V2, RESTIC, WORK = (Path(a) for a in sys.argv[1:5])
if WORK.exists():
    sys.exit(f"{WORK} exists: give a new directory (it is filled with test data)")
WORK.mkdir(parents=True)
PW = "perf-password"
FILES, SIZE, CHANGED, ROUNDS = 2000, 16 * 1024, 20, 10
rng = random.Random(7)

data = WORK / "data"
for i in range(FILES):
    d = data / f"d{i % 50:02}"
    d.mkdir(parents=True, exist_ok=True)
    (d / f"f{i}.bin").write_bytes(rng.randbytes(SIZE))
all_files = sorted(data.rglob("*.bin"))

def y(p): return str(p).replace("\\", "/")

CONFIG = """application:
  name: shop
  schedule: "0 3 * * *"
  sources:
    files:
      - name: uploads
        paths: ["{data}"]
  storage:
    kind: local
    path: "{repo}"
    password_env: PERF_PASSWORD
  retention:
    keep_last: 100
  verification:
    level: 1
  restore:
    steps:
      - restore_files: {{ source: uploads, target: "{work}/restore" }}
"""

def install(name):
    d = WORK / name
    d.mkdir()
    (d / "vaultline.yml").write_text(CONFIG.format(data=y(data), repo=y(d / "repo"), work=y(d)))
    return d

env = dict(os.environ, PERF_PASSWORD=PW, RESTIC_PASSWORD=PW,
           PATH=str(RESTIC.parent) + os.pathsep + os.environ["PATH"])

def run(argv, state=None, ok=(0,)):
    e = dict(env)
    if state is not None:
        e["VAULTLINE_STATE_DIR"] = str(state)
    t = time.perf_counter()
    p = subprocess.run(argv, env=e, capture_output=True)
    dt = time.perf_counter() - t
    if p.returncode not in ok:
        sys.exit(f"{argv} exit {p.returncode}\n{p.stdout[-2000:]}\n{p.stderr[-2000:]}")
    return dt, p

v2, v3 = install("v2"), install("v3")
raw = WORK / "raw-repo"
run([str(RESTIC), "init", "--repo", str(raw)])

def vl(exe, inst, *args, ok=(0,)):
    return run([str(exe), *args, "--config", str(inst / "vaultline.yml")], inst / "state", ok)

times = {"restic": [], "2.0.3": [], "3.0": []}
for r in range(ROUNDS + 1):
    if r:
        for f in rng.sample(all_files, CHANGED):
            f.write_bytes(rng.randbytes(SIZE))
    order = [("restic", lambda: run([str(RESTIC), "backup", "--repo", str(raw), "--tag", "perf", str(data)])),
             ("2.0.3", lambda: vl(V2, v2, "backup", "run", "--json")),
             ("3.0", lambda: vl(V3, v3, "backup", "run", "--json"))]
    rng.shuffle(order)  # spread drift across all three
    for name, f in order:
        times[name].append(f()[0])

def summary(xs):
    return {"first_s": round(xs[0], 3), "incremental_median_s": round(statistics.median(xs[1:]), 3),
            "incremental_min_s": round(min(xs[1:]), 3), "incremental_max_s": round(max(xs[1:]), 3)}

result = {"dataset": f"{FILES} files x {SIZE // 1024} KiB ({FILES * SIZE // 2**20} MiB), {CHANGED} files changed per round, {ROUNDS} incremental rounds",
          "backup": {k: summary(v) for k, v in times.items()}}

def status_latency(n=10):
    out = {}
    for label, args in (("offline", ["status", "--json", "--offline"]), ("online", ["status", "--json"])):
        xs = [vl(V3, v3, *args, ok=(0, 10, 11, 12))[0] for _ in range(n)]
        out[label + "_median_s"] = round(statistics.median(xs), 3)
    return out

def rebuild(reps=3):
    xs = []
    for i in range(reps):
        st = WORK / f"rebuild-state-{len(times['3.0'])}-{i}"
        dt, p = run([str(V3), "state", "rebuild", "--json", "--config", str(v3 / "vaultline.yml")], st)
        xs.append(dt)
    return round(statistics.median(xs), 3)

snaps_a = len(times["3.0"])
result["status_3.0"] = {f"{snaps_a}_snapshots": status_latency()}
reb_a = rebuild()
for _ in range(30):
    for f in rng.sample(all_files, CHANGED):
        f.write_bytes(rng.randbytes(SIZE))
    vl(V3, v3, "backup", "run", "--json")
snaps_b = snaps_a + 30
result["status_3.0"][f"{snaps_b}_snapshots"] = status_latency()
reb_b = rebuild()
result["rebuild_3.0"] = {f"{snaps_a}_snapshots_median_s": reb_a, f"{snaps_b}_snapshots_median_s": reb_b,
                         "per_snapshot_s": round((reb_b - reb_a) / (snaps_b - snaps_a), 4)}
_, p = run([str(RESTIC), "version"])
result["restic"] = p.stdout.decode().strip()
print(json.dumps(result, indent=2))
