//! Runs `scripts/release_version.py` itself in disposable Git repositories, the way the release
//! workflow runs it. Each test gets its own home and Git configuration, so the developer's Git
//! setup is never read, and nothing is published or fetched.
#![cfg(unix)]

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tempfile::TempDir;

/// One throwaway repository holding a copy of the release script in `scripts/`, as the workflow
/// checks it out.
struct Repo {
    _root: TempDir,
    path: PathBuf,
    home: PathBuf,
    gitconfig: PathBuf,
}

impl Repo {
    fn new() -> Self {
        let root_dir = TempDir::new().expect("temporary directory");
        let root = root_dir.path().to_path_buf();
        let (home, path) = (root.join("home"), root.join("repo"));
        fs::create_dir_all(&home).expect("create home");
        fs::create_dir_all(path.join("scripts")).expect("create scripts directory");
        let gitconfig = root.join("gitconfig");
        fs::write(&gitconfig, "").expect("empty global Git config");
        fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/release_version.py"),
            path.join("scripts/release_version.py"),
        )
        .expect("copy the release script");
        let repo = Self {
            _root: root_dir,
            path,
            home,
            gitconfig,
        };
        repo.git(&["init", "-q", "--template="]);
        repo.git(&["config", "user.name", "DiffNib Test"]);
        repo.git(&["config", "user.email", "test@example.invalid"]);
        repo
    }

    /// A command in the repository with the sandbox's home and Git configuration. Inherited Git
    /// settings would point the test at something outside the sandbox, so they are removed.
    fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("GIT_") {
                command.env_remove(name);
            }
        }
        command
            .current_dir(&self.path)
            .env("HOME", &self.home)
            .env("GIT_CONFIG_GLOBAL", &self.gitconfig)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("XDG_CONFIG_HOME", self.home.join(".config"))
            .env("LC_ALL", "C");
        command
    }

    fn git(&self, args: &[&str]) -> String {
        let output = self.command("git").args(args).output().expect("run git");
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout)
            .expect("UTF-8 output from git")
            .trim()
            .to_string()
    }

    /// Makes an empty commit and returns its full hash.
    fn commit(&self, message: &str) -> String {
        self.git(&["commit", "-q", "--allow-empty", "-m", message]);
        self.git(&["rev-parse", "HEAD"])
    }

    fn release(&self, args: &[&str]) -> Output {
        self.command("python3")
            .arg("scripts/release_version.py")
            .args(args)
            .output()
            .expect("run python3")
    }

    /// Runs the script, which must succeed, and returns what it printed.
    fn release_stdout(&self, args: &[&str]) -> String {
        let output = self.release(args);
        assert!(
            output.status.success(),
            "release_version.py {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).expect("UTF-8 output from the script")
    }
}

/// Base tagged v1.9.9, then commit A untagged, then commit B tagged v1.10.0. Returns A and B.
fn released_history(repo: &Repo) -> (String, String) {
    repo.commit("Base");
    repo.git(&["tag", "v1.9.9"]);
    let a = repo.commit("A");
    let b = repo.commit("B");
    repo.git(&["tag", "v1.10.0"]);
    (a, b)
}

#[test]
fn ac01_newer_names_the_latest_release_that_a_commit_lacks() {
    let repo = Repo::new();
    let (a, _) = released_history(&repo);
    repo.git(&["checkout", "-q", &a]);
    // v1.10.0 is the latest release by number, not by text, and A does not contain it.
    assert_eq!(repo.release_stdout(&["newer"]), "v1.10.0\n");
    // A commit with an older release's own tag lacks v1.10.0 just the same.
    repo.git(&["checkout", "-q", "v1.9.9"]);
    assert_eq!(repo.release_stdout(&["newer"]), "v1.10.0\n");
}

#[test]
fn ac01_an_error_in_the_ancestry_check_fails_the_command_instead_of_printing_nothing() {
    let repo = Repo::new();
    let (a, _) = released_history(&repo);
    // A tag that names a blob is not a commit, so Git's ancestry check fails with status 128.
    fs::write(repo.path.join("notes.txt"), "not a commit\n").expect("write a file");
    let blob = repo.git(&["hash-object", "-w", "notes.txt"]);
    repo.git(&["tag", "-f", "v1.10.0", &blob]);
    repo.git(&["checkout", "-q", &a]);
    let output = repo.release(&["newer"]);
    assert!(
        !output.status.success(),
        "newer must fail when the check errors"
    );
    assert!(
        output.stdout.is_empty(),
        "newer printed {:?} after an error",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("v1.10.0"),
        "the error must name the tag: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn ac02_newer_is_silent_with_no_tags_and_next_is_1_0_0() {
    let repo = Repo::new();
    repo.commit("Base");
    assert_eq!(repo.release_stdout(&["newer"]), "");
    assert_eq!(repo.release_stdout(&["next"]), "1.0.0\n");
}

#[test]
fn ac02_newer_is_silent_at_the_latest_release_and_after_it_and_versions_are_unchanged() {
    let repo = Repo::new();
    let (_, b) = released_history(&repo);
    assert_eq!(repo.release_stdout(&["newer"]), "", "at the tagged commit");
    repo.commit("C");
    assert_eq!(
        repo.release_stdout(&["newer"]),
        "",
        "after the tagged commit"
    );
    assert_eq!(repo.release_stdout(&["next"]), "1.10.1\n");
    assert_eq!(repo.release_stdout(&["next", "--bump", "major"]), "2.0.0\n");
    repo.git(&["checkout", "-q", &b]);
    assert_eq!(
        repo.release_stdout(&["next"]),
        "1.10.1\n",
        "next at the tagged commit"
    );
}
