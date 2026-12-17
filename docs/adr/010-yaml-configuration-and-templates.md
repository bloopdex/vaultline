# ADR-010 — YAML configuration format and template-driven init

*Status: accepted · recorded 2026-09-14*

> **Amendment (2026-12-17, ADR-011):** "FTP remains excluded" is
> superseded. `init` now offers a fourth template, `ftp`. It is listed
> last and generated with `tls: explicit` (FTPS), and its comments
> explain the plaintext caveat. The rest of this record stands.

## Context

v1.0.0 shipped with a TOML configuration (`vaultline.toml`) and a single
hardcoded init template. Two post-1.0 goals collide there: the
configuration should be the easiest possible first-run experience, and
the ecosystem fact that the mainstream YAML library (serde_yaml) was
archived in 2024 — while TOML tooling fragmentation argues against
keeping TOML as the primary user format. The first-run story
(`vaultline init` → choose a backend → fill in a few fields → first
backup) needs templates, and templates must only ever advertise what the
implementation actually supports.

## Decision

**The configuration format is YAML, exclusively, since v2.0.0** — a
deliberate breaking change:

- **No migration command and no dual-format compatibility**: v1.0.0
  shipped days before v2.0.0 and has no users (verified — the release is
  6 days old). Keeping two parsers forever to protect zero users is pure
  cost: two attack surfaces, two fuzz targets, and a permanent
  "YAML (new), TOML (legacy)" answer in the docs. The single-format
  answer is "Vaultline configurations are YAML." A `.toml` path is
  refused with a named error directing to docs/config.md
  (`config::refuse_v1_toml`, extension-checked, exit 2) — an existing
  v1 file fails loudly and explains itself rather than being silently
  ignored. The state file was always a separate JSON document and is
  untouched; the canonical model (ADR-003) is untouched — YAML is an
  input representation only.
- **The parser is `noyalib` 0.0.43**, pinned. It is pure Rust
  (`#![forbid(unsafe_code)]` — no libyaml C code to audit), actively
  maintained (last publish 2026-09-08), serde-integrated, and the
  designated successor of serde_yml. Rejected alternatives:
  `serde_yaml` (archived, unmaintained since 2024), `serde_yml`
  (deprecated 2026-05; 0.0.13 is a forwarding shim to noyalib),
  `serde_yaml_ng` (unmaintained since 2024-05). The wire structs were
  already plain serde (`deny_unknown_fields`, deserialize-only), so the
  swap is localized to `config::parse_str`; the `toml` crate dependency
  is dropped entirely.
- **Strictness preserved and extended** — the parser configuration is
  `ParserConfig::new().duplicate_key_policy(Error)`: duplicate keys are
  rejected (YAML's default silently keeps the last; the TOML format this
  replaced rejected them, and a typo'd duplicate block must fail).
  Default budgets otherwise (depth 128, alias-expansion caps with a 10:1
  alias/anchor ratio heuristic, event/node/scalar caps) bound every
  hostile pattern within the existing 10 MiB file cap.
- **The behaviors were probed empirically before the swap and are pinned
  by tests** (`yaml_*` tests in `vaultline-core::config`): YAML 1.2 core
  schema (the 1.1 bool words `yes/no/on/off` are ordinary strings —
  only `true`/`false` resolve as booleans); errors carry
  `line … column …` spans with field context; multi-document input is
  rejected; tabs in indentation are rejected; a 2000-alias bomb trips
  `alias_anchor_ratio heuristic tripped`; a `!!binary` tag into a String
  field is a clean type-mismatch error; `deny_unknown_fields` is
  enforced by plain `from_str`; `"C:\srv"` (double-quoted) is a parse
  error while `'C:\srv'` and `C:/srv` work — documented in
  docs/config.md's "YAML quoting pitfalls".
- **`vaultline init` is template-driven and honest about backends**:
  three templates — `local`, `s3`, `sftp` — exactly the storage kinds
  the implementation carries (ADR-004). **FTP remains excluded**
  (ADR-004: plaintext by default, no resumability guarantees, weak
  metadata — the exclusion stands; no template, no selection, no
  exception), and GCS/Azure remain unimplemented with their ADR-009
  triggers unchanged — neither is selectable. `--template` is a clap
  ValueEnum (an unknown kind exits 2 listing the valid kinds); on a
  terminal a missing flag prompts (numbered list, empty = local) on
  stderr; without a terminal the flag is required (exit 2 — scripts are
  explicit, nothing is guessed). Each template is a minimal working
  definition — commented advanced options, `# CHANGE` markers on
  must-change values, credentials only as environment-variable names —
  and every template is proven to parse+validate warning-free for any
  legal name (unit tests), with `init` re-validating the written file at
  the boundary.
- **Hardening closure**: `config::read_config_file` is now the single
  pre-parse gate (removed-format refusal, existence, the 10 MiB cap) and
  `vaultline validate` uses it too — it previously read the file without
  the size cap.

## Consequences

- One configuration format, one parser, one fuzz target; the mutation
  harness (2000 deterministic rounds) and the nightly libFuzzer job now
  exercise the YAML parser.
- The benchmark baseline's `config_load_validate` metric is re-baselined
  (the measured unit changed — a new parser); the 3x regression gate
  applies against the new baseline.
- docs/config.md is the YAML reference with a "YAML quoting pitfalls"
  section; docs/vps.md carries the VPS walkthrough and the FTP-vs-SFTP
  explanation; README leads with the Getting Started flow.
- A v1 user's `.toml` file fails with the named error — the cost of the
  breaking decision, accepted because no users exist.

## Alternatives considered

- **Dual-format compatibility (v1.1.0)** — rejected: two parsers and two
  documented formats indefinitely, for zero known users.
- **A `migrate-config` command** — rejected with the same rationale
  (user decision recorded 2026-09-14); the named refusal error is the
  whole story.
- **`ParserConfig::strict()`** — rejected: its 1 MB document cap would
  reject legitimate configurations up to the documented 10 MiB limit.
- **TOML retained as the primary format** — rejected: the archived
  YAML-ecosystem argument cuts the other way for TOML tooling, and the
  getting-started goal wants the format users most often already know.

## Revisit conditions

- If a real v1.0 user appears with a TOML definition they cannot
  rewrite, a one-shot migration command can be added without re-opening
  this decision (the wire structs are format-agnostic).
- If noyalib becomes unmaintained, the parser is an isolated
  `config::parse_str` swap — the pinned behavior tests are the migration
  contract for any replacement.
- The GCS/Azure/FTP triggers of ADR-004/ADR-009 are unchanged by this
  ADR; when one triggers, its template joins the selectable set at that
  time.
