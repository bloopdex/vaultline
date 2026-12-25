//! The configuration templates written by `vaultline init` — one per
//! storage backend Vaultline actually implements (ADR-010: local, s3, sftp;
//! ADR-011 adds ftp, last in the prompt order — the least-recommended
//! backend, generated with FTPS). Every template must
//! always be a VALID configuration for any legal name — tests enforce that
//! invariant per backend, and `init` re-validates the file it writes.

/// The backend a template configures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum TemplateKind {
    /// A plain directory on this host.
    Local,
    /// Any S3-compatible object storage.
    S3,
    /// SSH file transfer to a server holding the repositories.
    Sftp,
    /// An FTP server — generated with FTPS (explicit TLS); plaintext only
    /// by editing `tls: none` (ADR-011).
    Ftp,
}

impl TemplateKind {
    /// Every selectable template, in prompt order.
    pub const ALL: [TemplateKind; 4] = [
        TemplateKind::Local,
        TemplateKind::S3,
        TemplateKind::Sftp,
        TemplateKind::Ftp,
    ];

    /// The stable kind name (the `kind = "..."` value and the prompt label).
    pub fn name(self) -> &'static str {
        match self {
            TemplateKind::Local => "local",
            TemplateKind::S3 => "s3",
            TemplateKind::Sftp => "sftp",
            TemplateKind::Ftp => "ftp",
        }
    }

    /// Resolve a kind name typed at the prompt; `None` when unknown.
    pub fn from_name(name: &str) -> Option<TemplateKind> {
        match name {
            "local" => Some(TemplateKind::Local),
            "s3" => Some(TemplateKind::S3),
            "sftp" => Some(TemplateKind::Sftp),
            "ftp" => Some(TemplateKind::Ftp),
            _ => None,
        }
    }
}

/// The shared header: what the file is, how to check it, and that
/// credentials are environment-variable names, never literals.
const HEADER: &str = r#"# vaultline.yml — one Application Recovery Definition.
# What this file declares, engine-agnostically: everything the application
# needs to be recreated (sources, databases, volumes, storage, retention,
# verification, restore procedure). Vaultline orchestrates mature backup
# engines (restic) to execute it — it never reimplements deduplication,
# compression, or encryption.
#
# Credentials are NEVER literal values: every secret field names the
# environment variable holding the value (export it before running
# vaultline).
#
# Check it anytime with: vaultline validate
# Regenerate with:       vaultline init --template <local|s3|sftp|ftp>
"#;

/// The shared body up to the storage block: the application identity, one
/// files source, and commented examples for databases and volumes.
const BODY: &str = r#"
version: 2                     # the configuration format (Vaultline 3)
application:
  name: "{name}"
  description: "What this application is"

  # Sources: files, git remotes, and config references.
  # A config reference is RECORDED but never copied — secrets stay where
  # they are; the restore procedure re-provisions them.
  sources:
    files:
      - name: uploads
        paths:
          - /srv/{name}/uploads
    # config_refs:
    #   - name: env
    #     path: /srv/{name}/.env
    #     note: "secrets — reference only"
    # git:
    #   - name: repo
    #     remote: https://github.com/you/{name}.git
    #     reference: main
    #     capture: mirror          # mirror | reference

  # Databases are captured through their engine's consistency mechanism —
  # never by copying live database files. For a PostgreSQL database:
  # databases:
  #   - name: main
  #     kind: postgresql           # postgresql | mysql | mariadb | sqlite
  #     url_env: "{NAME}_DATABASE_URL"   # the env var holding the connection string
  #     consistency:
  #       logical:
  #         format: custom         # custom (-Fc) | sql
  # For a SQLite database use `path: /srv/{name}/app.db` instead of
  # `url_env`, and `format: sql` (the backup API only produces plain SQL).

  # Docker volumes:
  # volumes:
  #   - name: "{name}_data"
  #     capture: direct            # direct | sidecar | pause-first
  #     container: app             # pause-first only: the writer container to pause
  #     image: alpine:3.20         # sidecar only: the capture container image
  # sidecar captures through a read-only sidecar container (works where the
  # host cannot reach the volume's mountpoint — e.g. Docker Desktop); it
  # pulls the declared image (default "alpine") on first use.
"#;

/// The shared tail after the storage block: the policies and the ordered
/// restore procedure.
const TAIL: &str = r#"
  # Policies: when components are backed up, how long their snapshots are
  # kept, and how they are verified. A source, database or volume belongs
  # to the first policy unless it names another with `policy: <name>`;
  # each policy's components are captured into their own snapshot.
  policies:
    - name: default
      # schedule: "30 2 * * *"   # backup schedule: 5-field cron (minute
      #                             hour day-of-month month day-of-week)

      # Retention is deterministic and explainable; at least one count must
      # be non-zero (all-zero would delete everything on the first prune).
      retention:
        keep_last: 14
        keep_daily: 7
        keep_weekly: 4
        keep_monthly: 6
        keep_yearly: 1

      # Verification: the level a snapshot must reach before it counts as
      # healthy (L1 command succeeded … L6 full recovery rehearsal). The
      # schedule runs through `vaultline schedule run` or the generated
      # systemd timer. App checks are shell-free argv commands run against
      # the rehearsal (CWD is the rehearsal root, VAULTLINE_REHEARSAL_DIR
      # names it):
      verification:
        level: 3
        # schedule: "0 3 * * 7"
        # app_checks:
        #   - name: pg-integrity
        #     command: psql
        #     args: ["-c", "SELECT 1"]
    # A second policy, e.g. a database dumped every hour (give the database
    # `policy: hourly`):
    # - name: hourly
    #   schedule: "0 * * * *"
    #   retention: { keep_last: 48 }
    #   verification: { level: 2 }
  # Level L6 requires the rehearsal root:
  # rehearsal:
  #   target: /srv/rehearsal/{name}

  # The ordered restore procedure — what a fresh host follows to reconstruct
  # this application after a disaster.
  restore:
    steps:
      - restore_files:
          source: uploads
          target: /srv/{name}/uploads
    # Cross-platform restore: declared production paths translated to this
    # host's layout (longest prefix wins; later entries break ties; also
    # `vaultline restore --path-map from=to`, which overrides on ties):
    # path_map:
    #   - from: /srv
    #     to: C:/srv
    # - restore_database:
    #     database: main
    #     target_database: "{name}"
    # - restore_volume:
    #     volume: "{name}_data"
    # - wait_healthy:
    #     url: http://localhost:3000/health
"#;

/// The local template: the repository lives in a plain directory here.
const LOCAL: &str = r#"
  # WHERE the snapshot repository lives (ADR-V0-4). A local directory on
  # this host:
  storage:
    kind: local
    path: /var/backups/{name}          # CHANGE: the repository directory
    password_env: RESTIC_PASSWORD_{NAME}
    # repository: "{name}"          # repository name (default: the application name)
"#;

/// The s3 template: any S3-compatible object storage (AWS, MinIO, Wasabi,
/// Backblaze B2's S3 API, …).
const S3: &str = r#"
  # WHERE the snapshot repository lives (ADR-V0-4). Any S3-compatible
  # object storage. `region` names the env var exported as AWS_DEFAULT_REGION;
  # the key/secret names are conventional but can be any env vars you export.
  storage:
    kind: s3
    endpoint: https://s3.example.com    # CHANGE: the S3-compatible endpoint
    bucket: "{name}-backups"           # CHANGE: the bucket name
    region: AWS_DEFAULT_REGION
    access_key_env: AWS_ACCESS_KEY_ID
    secret_key_env: AWS_SECRET_ACCESS_KEY
    password_env: RESTIC_PASSWORD_{NAME}
    # repository: "{name}"          # repository name (default: the application name)
"#;

/// The sftp template: repositories live on a server Vaultline reaches over
/// SSH (SFTP — the encrypted file-transfer protocol, NOT plaintext FTP).
const SFTP: &str = r#"
  # WHERE the snapshot repository lives (ADR-V0-4). A server reached over
  # SFTP (SSH file transfer — encrypted; not to be confused with FTP or
  # FTPS, see docs/vps.md). `key_file` wires non-interactive key
  # authentication and `known_hosts` verifies the server key (an unknown
  # or changed key always fails) — both optional but recommended; see
  # docs/config.md.
  storage:
    kind: sftp
    host: backup.example.com        # CHANGE: the SSH server
    port: 22
    user: vaultline                 # CHANGE: the SSH user
    path: /srv/backups              # CHANGE: the remote directory holding repositories
    # key_file: /root/.ssh/id_backup        # optional: the SSH private key
    # known_hosts: /etc/ssh/ssh_known_hosts  # optional: server-key verification
    password_env: RESTIC_PASSWORD_{NAME}
    # repository: "{name}"          # repository name (default: the application name)
"#;

/// The ftp template (ADR-011): FTPS by default. Repository CONTENTS are
/// always restic-encrypted; `tls` decides whether the login and the
/// traffic are.
const FTP: &str = r#"
  # WHERE the snapshot repository lives (ADR-V0-4). An FTP server, reached
  # through restic's rclone backend (needs the `rclone` binary on PATH, or
  # VAULTLINE_RCLONE_BIN). Prefer kind: sftp when the server offers SSH.
  #
  # tls is REQUIRED:
  #   explicit — FTPS via AUTH TLS (usually port 21) — recommended
  #   implicit — FTPS on a TLS-only port (usually 990)
  #   none     — PLAINTEXT FTP: the FTP password and all traffic cross the
  #              network unencrypted; anyone on the path can capture the
  #              login and delete or replace repository files. Vaultline
  #              warns on every run.
  # The server's TLS certificate is always verified (there is no option to
  # skip it). Passive mode only.
  storage:
    kind: ftp
    host: ftp.example.com           # CHANGE: the FTP server
    port: 21
    user: vaultline                 # CHANGE: the FTP user
    ftp_password_env: FTP_PASSWORD_{NAME}
    path: backups                   # CHANGE: the remote directory holding repositories
    tls: explicit
    password_env: RESTIC_PASSWORD_{NAME}
    # repository: "{name}"          # repository name (default: the application name)
"#;

/// Render the template for a backend and an application name. The name must
/// already have passed [`vaultline_core::config::validate_application_name`].
pub fn render(kind: TemplateKind, name: &str) -> String {
    let template = match kind {
        TemplateKind::Local => LOCAL,
        TemplateKind::S3 => S3,
        TemplateKind::Sftp => SFTP,
        TemplateKind::Ftp => FTP,
    };
    let body = format!("{HEADER}{BODY}{template}{TAIL}");
    // Variable names get `_` for `-`: neither `export` nor systemd's
    // EnvironmentFile= accepts a hyphenated name.
    body.replace("{name}", name)
        .replace("{NAME}", &name.to_uppercase().replace('-', "_"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use vaultline_core::config::{parse_str, validate};

    fn rendered_validates(kind: TemplateKind) {
        let contents = render(kind, "thornwa");
        let outcome = validate(parse_str(&contents).expect("template parses"));
        assert!(
            outcome.is_valid(),
            "{} template failed validation: {:?}",
            kind.name(),
            outcome.errors
        );
        assert!(
            outcome.warnings.is_empty(),
            "{} template should not warn: {:?}",
            kind.name(),
            outcome.warnings
        );
        assert_eq!(outcome.version, 2, "init writes the current format");
        let app = outcome.application.expect("application");
        assert_eq!(app.name, "thornwa");
        assert_eq!(app.sources.len(), 1);
        assert_eq!(app.restore.steps.len(), 1);
        assert_eq!(app.policy_names(), ["default"]);
    }

    /// The migration golden (DECISIONS §5): what 2.0.3's `init` wrote, for
    /// every backend, migrates losslessly, and the migrated file equals
    /// this release's own template, comments aside.
    #[test]
    fn the_2x_templates_migrate_to_this_template() {
        for kind in TemplateKind::ALL {
            let path = format!(
                "{}/tests/fixtures/config-v1/init-{}.yml",
                env!("CARGO_MANIFEST_DIR"),
                kind.name()
            );
            let v1 = std::fs::read_to_string(&path).expect("fixture");
            let before = validate(parse_str(&v1).expect("parse"))
                .application
                .expect("valid v1");
            let vaultline_core::config::Migration::Migrated(v2) =
                vaultline_core::config::migrate(&v1).expect("migrates")
            else {
                panic!("{path} is version 1");
            };
            let after = validate(parse_str(&v2).expect("parse"));
            assert_eq!(after.version, 2);
            assert_eq!(
                after.application.as_ref(),
                Some(&before),
                "{path} migrates losslessly"
            );
            let current = validate(parse_str(&render(kind, "thornwa")).expect("parse"));
            assert_eq!(
                current.application,
                Some(before),
                "{path}: the 3.0 template means the same"
            );
        }
    }

    /// The template must always be a valid configuration for any legal name —
    /// `init` promises to write a file that `validate` accepts, per backend.
    #[test]
    fn rendered_local_template_validates() {
        rendered_validates(TemplateKind::Local);
        let contents = render(TemplateKind::Local, "thornwa");
        let outcome = validate(parse_str(&contents).unwrap());
        match outcome.application.unwrap().storage.kind {
            vaultline_core::model::StorageKind::Local { .. } => {}
            other => panic!("local template produced {other:?}"),
        }
    }

    #[test]
    fn rendered_s3_template_validates() {
        rendered_validates(TemplateKind::S3);
        let contents = render(TemplateKind::S3, "thornwa");
        let outcome = validate(parse_str(&contents).unwrap());
        match outcome.application.unwrap().storage.kind {
            vaultline_core::model::StorageKind::S3Compatible { .. } => {}
            other => panic!("s3 template produced {other:?}"),
        }
    }

    #[test]
    fn rendered_sftp_template_validates() {
        rendered_validates(TemplateKind::Sftp);
        let contents = render(TemplateKind::Sftp, "thornwa");
        let outcome = validate(parse_str(&contents).unwrap());
        match outcome.application.unwrap().storage.kind {
            vaultline_core::model::StorageKind::Sftp { .. } => {}
            other => panic!("sftp template produced {other:?}"),
        }
    }

    /// The ftp template validates warning-free and is generated with FTPS —
    /// plaintext is never what `init` writes (ADR-011).
    #[test]
    fn rendered_ftp_template_validates_with_ftps() {
        rendered_validates(TemplateKind::Ftp);
        let contents = render(TemplateKind::Ftp, "thornwa");
        let outcome = validate(parse_str(&contents).unwrap());
        match outcome.application.unwrap().storage.kind {
            vaultline_core::model::StorageKind::Ftp {
                tls, ftp_password, ..
            } => {
                assert_eq!(tls, vaultline_core::model::FtpTls::Explicit);
                assert_eq!(
                    ftp_password,
                    vaultline_core::model::Secret::Env("FTP_PASSWORD_THORNWA".into())
                );
            }
            other => panic!("ftp template produced {other:?}"),
        }
        assert!(
            contents.contains("PLAINTEXT"),
            "the plaintext caveat is spelled out"
        );
    }

    /// Secrets appear only as `*_env` names — never as literal values.
    #[test]
    fn templates_never_contain_literal_credentials() {
        for kind in TemplateKind::ALL {
            let contents = render(kind, "thornwa");
            // A literal credential would be `password: <value>` /
            // `secret_key: <value>` — the templates only ever carry the
            // `*_env` names.
            assert!(
                !contents.contains("password:"),
                "{} template contains a literal password",
                kind.name()
            );
            assert!(
                !contents.contains("secret_key:"),
                "{} template contains a literal secret key",
                kind.name()
            );
        }
    }

    /// Every secret field in every template uses the `*_env` convention.
    #[test]
    fn templates_keep_env_var_convention() {
        for kind in TemplateKind::ALL {
            let contents = render(kind, "thornwa");
            assert!(contents.contains("password_env:"), "{}", kind.name());
        }
        for line in render(TemplateKind::S3, "thornwa").lines() {
            let trimmed = line.trim_start();
            // `region` is the one credential field that is not `*_env`-named;
            // its value IS the env-var name by the schema's documented
            // semantics (exported as AWS_DEFAULT_REGION).
            if trimmed.starts_with("access_key") || trimmed.starts_with("secret_key") {
                assert!(
                    trimmed.contains("_env:"),
                    "s3 credential line is not an env-var name: {line}"
                );
            }
            if trimmed.starts_with("region") {
                assert!(
                    trimmed.ends_with("AWS_DEFAULT_REGION"),
                    "s3 region line does not name an env var: {line}"
                );
            }
        }
    }

    /// The values a new user must replace are marked with `# CHANGE`.
    #[test]
    fn template_must_change_values_are_marked() {
        for kind in TemplateKind::ALL {
            let contents = render(kind, "thornwa");
            assert!(
                contents.contains("# CHANGE"),
                "{} template marks no must-change values",
                kind.name()
            );
        }
    }

    #[test]
    fn hyphenated_names_give_exportable_variable_names() {
        let contents = render(TemplateKind::Ftp, "my-app");
        assert!(
            contents.contains("password_env: RESTIC_PASSWORD_MY_APP"),
            "{contents}"
        );
        assert!(
            contents.contains("ftp_password_env: FTP_PASSWORD_MY_APP"),
            "{contents}"
        );
        assert!(
            contents.contains("name: my-app") || contents.contains("name: \"my-app\""),
            "{contents}"
        );
    }
}
