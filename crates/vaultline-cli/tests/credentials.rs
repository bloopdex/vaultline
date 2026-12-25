//! Credential sources (DESIGN D-6) through the real binary and real
//! restic: a repository password from a file, a command and a systemd
//! credential works, and no form of it appears in any output or in any
//! file of the state directory, on success or on failure (DECISIONS §6.1,
//! §12.12).

mod support;
use support::skip;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// A hostile password (DECISIONS §12.12).
const PASSWORD: &str = "p\"a\\ss@w%rd: x";

fn restic_installed() -> bool {
    if let Some(bin) = std::env::var_os("VAULTLINE_RESTIC_BIN") {
        return PathBuf::from(bin).is_file();
    }
    Command::new("restic")
        .arg("version")
        .output()
        .is_ok_and(|o| o.status.success())
}

fn forms() -> Vec<String> {
    vec![
        PASSWORD.to_string(),
        serde_json::to_string(PASSWORD)
            .unwrap()
            .trim_matches('"')
            .to_string(),
        "p%22a%5Css%40w%25rd%3A%20x".to_string(),
        "p%22a%5css%40w%25rd%3a%20x".to_string(),
    ]
}

fn yaml(p: &Path) -> String {
    p.display().to_string().replace('\\', "/")
}

/// A command printing `file` (and, failing, also to stderr, then exit 1).
fn print_command(file: &Path, fail: bool) -> String {
    let path = file.display().to_string();
    let argv: Vec<String> = match (cfg!(windows), fail) {
        (true, false) => vec!["cmd".into(), "/c".into(), "type".into(), path],
        (true, true) => vec![
            "cmd".into(),
            "/c".into(),
            format!("type {path} & type {path} 1>&2 & exit 1"),
        ],
        (false, false) => vec!["cat".into(), path],
        (false, true) => vec![
            "sh".into(),
            "-c".into(),
            format!("cat '{path}'; cat '{path}' >&2; exit 1"),
        ],
    };
    serde_json::to_string(&argv).expect("argv")
}

struct Fixture {
    dir: tempfile::TempDir,
    secret_file: PathBuf,
    outputs: Vec<Output>,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(dir.path().join("uploads")).expect("uploads");
        std::fs::write(dir.path().join("uploads/a.txt"), "data").expect("file");
        let secrets = dir.path().join("secrets");
        std::fs::create_dir_all(&secrets).expect("secrets");
        let secret_file = secrets.join("restic-pw");
        // A trailing line break, as `echo` writes it, is not part of it.
        std::fs::write(&secret_file, format!("{PASSWORD}\n")).expect("secret");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&secret_file, std::fs::Permissions::from_mode(0o600))
                .expect("chmod");
        }
        Self {
            dir,
            secret_file,
            outputs: Vec::new(),
        }
    }

    fn configure(&self, password_source: &str) {
        let config = format!(
            "version: 2\napplication:\n  name: shop\n  sources:\n    files:\n      - name: uploads\n        paths: [\"{}\"]\n  storage:\n    kind: local\n    path: \"{}\"\n    {password_source}\n  policies:\n    - name: nightly\n      retention: {{ keep_last: 3 }}\n      verification: {{ level: 3 }}\n",
            yaml(&self.dir.path().join("uploads")),
            yaml(&self.dir.path().join("repos")),
        );
        std::fs::write(self.dir.path().join("vaultline.yml"), config).expect("config");
    }

    fn run(&mut self, args: &[&str], credentials: Option<&Path>) -> Output {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_vaultline"));
        cmd.args(args)
            .arg("--config")
            .arg(self.dir.path().join("vaultline.yml"))
            .env("VAULTLINE_STATE_DIR", self.dir.path().join("state"))
            .env_remove("CREDENTIALS_DIRECTORY")
            .env_remove("RESTIC_PASSWORD");
        if let Some(dir) = credentials {
            cmd.env("CREDENTIALS_DIRECTORY", dir);
        }
        let out = cmd.output().expect("vaultline runs");
        self.outputs.push(out.clone());
        out
    }

    /// No form of the password in any output so far, nor in any file of
    /// the state directory.
    fn assert_no_leak(&self, scenario: &str) {
        let mut texts: Vec<(String, String)> = Vec::new();
        for (i, out) in self.outputs.iter().enumerate() {
            texts.push((
                format!("output {i} stdout"),
                String::from_utf8_lossy(&out.stdout).into(),
            ));
            texts.push((
                format!("output {i} stderr"),
                String::from_utf8_lossy(&out.stderr).into(),
            ));
        }
        let mut stack = vec![self.dir.path().join("state")];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else if let Ok(bytes) = std::fs::read(&path) {
                    texts.push((
                        path.display().to_string(),
                        String::from_utf8_lossy(&bytes).into(),
                    ));
                }
            }
        }
        // A refused run writes no state, so only its output is there to scan.
        assert!(
            !self.outputs.is_empty(),
            "{scenario}: something was checked"
        );
        for (place, text) in &texts {
            for form in forms() {
                assert!(
                    !text.contains(&form),
                    "{scenario}: {place} holds a secret form: {text}"
                );
            }
        }
    }
}

fn code(out: &Output) -> Option<i32> {
    out.status.code()
}

fn text(out: &Output) -> String {
    format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// Backup, verify, status, doctor and history work with the password from
/// `source`, and leak nothing.
fn works_and_leaks_nothing(f: &mut Fixture, scenario: &str, credentials: Option<&Path>) {
    for args in [
        &["backup", "run", "--json"][..],
        &["backup", "verify", "latest", "--json"],
        &["history", "--json"],
    ] {
        let out = f.run(args, credentials);
        assert_eq!(code(&out), Some(0), "{scenario}: {args:?}: {}", text(&out));
    }
    for args in [&["status", "--json"][..], &["doctor", "--json"]] {
        f.run(args, credentials);
    }
    f.assert_no_leak(scenario);
}

#[test]
fn a_password_file_works_and_never_leaks() {
    if !restic_installed() {
        skip("restic not available");
        return;
    }
    let mut f = Fixture::new();
    f.configure(&format!("password_file: \"{}\"", yaml(&f.secret_file)));
    works_and_leaks_nothing(&mut f, "file", None);

    std::fs::remove_file(&f.secret_file).expect("remove");
    let out = f.run(&["backup", "run", "--json"], None);
    assert_eq!(code(&out), Some(6), "{}", text(&out));
    assert!(
        text(&out).contains("restic-pw"),
        "names the file: {}",
        text(&out)
    );
    f.assert_no_leak("file missing");
}

/// The permission check (DECISIONS §6.8): a secret file others can read
/// is refused before anything runs.
#[cfg(unix)]
#[test]
fn a_secret_file_readable_by_others_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    if !restic_installed() {
        skip("restic not available");
        return;
    }
    let mut f = Fixture::new();
    f.configure(&format!("password_file: \"{}\"", yaml(&f.secret_file)));
    std::fs::set_permissions(&f.secret_file, std::fs::Permissions::from_mode(0o644))
        .expect("chmod");
    let out = f.run(&["backup", "run", "--json"], None);
    assert_eq!(code(&out), Some(6), "{}", text(&out));
    assert!(text(&out).contains("chmod 600"), "{}", text(&out));
    assert!(
        !f.dir.path().join("repos").join("shop").exists(),
        "nothing ran"
    );
    f.assert_no_leak("file open to others");
}

#[test]
fn a_password_command_works_and_its_failure_never_leaks() {
    if !restic_installed() {
        skip("restic not available");
        return;
    }
    let mut f = Fixture::new();
    f.configure(&format!(
        "password_command: {}",
        print_command(&f.secret_file, false)
    ));
    works_and_leaks_nothing(&mut f, "command", None);

    // A failing command that prints the secret on both streams.
    f.configure(&format!(
        "password_command: {}",
        print_command(&f.secret_file, true)
    ));
    let out = f.run(&["backup", "run", "--json"], None);
    assert_eq!(code(&out), Some(6), "{}", text(&out));
    assert!(text(&out).contains("failed"), "{}", text(&out));
    f.assert_no_leak("command fails");
}

#[test]
fn a_systemd_credential_works_and_its_absence_is_named() {
    if !restic_installed() {
        skip("restic not available");
        return;
    }
    let mut f = Fixture::new();
    f.configure("password_credential: restic-pw");
    let credentials = f.secret_file.parent().expect("dir").to_path_buf();
    works_and_leaks_nothing(&mut f, "credential", Some(&credentials));

    let out = f.run(&["backup", "run", "--json"], None);
    assert_eq!(code(&out), Some(6), "{}", text(&out));
    assert!(
        text(&out).contains("LoadCredential=restic-pw"),
        "{}",
        text(&out)
    );
    f.assert_no_leak("credential missing");
}

#[test]
fn two_sources_for_the_password_are_a_config_error() {
    let mut f = Fixture::new();
    f.configure(&format!(
        "password_env: SOME_VAR\n    password_file: \"{}\"",
        yaml(&f.secret_file)
    ));
    let out = f.run(&["validate"], None);
    assert_eq!(code(&out), Some(2), "{}", text(&out));
    assert!(text(&out).contains("exactly one source"), "{}", text(&out));
}
