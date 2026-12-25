"""Backup-only comparison on a larger dataset: raw restic, 2.0.3, 3.0 before
and after the fixed manifest staging path.
Usage: python scripts/perf/parent.py <v3 fixed> <v3 unfixed> <v2> <restic> <workdir>"""
import json, os, random, statistics, subprocess, sys, time
from pathlib import Path

FIXED, UNFIXED, V2, RESTIC, WORK = (Path(a) for a in sys.argv[1:6])
if WORK.exists():
    sys.exit(f"{WORK} exists: give a new directory (it is filled with test data)")
WORK.mkdir(parents=True)
FILES, SIZE, CHANGED, ROUNDS = 2000, 256 * 1024, 20, 5
rng = random.Random(11)
data = WORK / "data"
for i in range(FILES):
    d = data / f"d{i % 50:02}"
    d.mkdir(parents=True, exist_ok=True)
    (d / f"f{i}.bin").write_bytes(rng.randbytes(SIZE))
all_files = sorted(data.rglob("*.bin"))
y = lambda p: str(p).replace("\\", "/")
CONFIG = """application:
  name: shop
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
env = dict(os.environ, PERF_PASSWORD="pw", RESTIC_PASSWORD="pw",
           PATH=str(RESTIC.parent) + os.pathsep + os.environ["PATH"])

def run(argv, state=None):
    e = dict(env)
    if state:
        e["VAULTLINE_STATE_DIR"] = str(state)
    t = time.perf_counter()
    p = subprocess.run(argv, env=e, capture_output=True)
    if p.returncode:
        sys.exit(f"{argv}: {p.returncode}\n{p.stderr[-1500:]}")
    return time.perf_counter() - t

jobs = {}
for name, exe in (("2.0.3", V2), ("3.0 before fix", UNFIXED), ("3.0", FIXED)):
    d = WORK / name.replace(" ", "-")
    d.mkdir()
    (d / "v.yml").write_text(CONFIG.format(data=y(data), repo=y(d / "repo"), work=y(d)))
    jobs[name] = lambda exe=exe, d=d: run([str(exe), "backup", "run", "--json", "--config", str(d / "v.yml")], d / "state")
raw = WORK / "raw"
run([str(RESTIC), "init", "--repo", str(raw)])
jobs["restic"] = lambda: run([str(RESTIC), "backup", "--repo", str(raw), str(data)])

times = {k: [] for k in jobs}
for r in range(ROUNDS + 1):
    if r:
        for f in rng.sample(all_files, CHANGED):
            f.write_bytes(rng.randbytes(SIZE))
    order = list(jobs.items())
    rng.shuffle(order)
    for k, f in order:
        times[k].append(f())
print(json.dumps({
    "dataset": f"{FILES} files x {SIZE // 1024} KiB ({FILES * SIZE // 2**20} MiB), {CHANGED} changed per round, {ROUNDS} incremental rounds",
    "backup": {k: {"first_s": round(v[0], 2), "incremental_median_s": round(statistics.median(v[1:]), 2)} for k, v in times.items()},
}, indent=2))
