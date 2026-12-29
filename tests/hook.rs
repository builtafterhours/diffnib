//! Drives the built `diffnib` binary through real Git commits, with a stand-in
//! `claude` provider on PATH. Each test gets its own home, Git configuration and
//! repository, so the developer's Git setup, hooks and keyring are never touched.
#![cfg(unix)]

use std::{
    ffi::OsStr,
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tempfile::TempDir;

const DIFFNIB: &str = env!("CARGO_BIN_EXE_diffnib");
const GENERATED: &str = "Generated subject";
const PROVIDER_JSON: &str =
    r#"{"is_error":false,"subtype":"success","result":"Generated subject"}"#;
/// Git's verbose-commit separator; everything from this line down is Git's diff.
const SCISSORS: &str = "------------------------ >8 ------------------------";

/// One throwaway world: home, Git config, stand-ins on PATH and a repository.
struct Sandbox {
    _root: TempDir,
    home: PathBuf,
    gitconfig: PathBuf,
    bin: PathBuf,
    repo: PathBuf,
    capture: PathBuf,
    provider_marker: PathBuf,
    root: PathBuf,
}

/// One way of configuring Git under which the user's own message must be kept.
struct Case {
    name: &'static str,
    settings: &'static [(&'static str, &'static str)],
    commit_args: &'static [&'static str],
}

/// The result of `git commit`, and the buffer its editor was given.
struct Commit {
    output: Output,
    buffer: String,
}

impl Sandbox {
    fn new() -> Self {
        let root_dir = TempDir::new().expect("temporary directory");
        let root = root_dir.path().to_path_buf();
        let (home, bin, repo) = (root.join("home"), root.join("bin"), root.join("repo"));
        for dir in [&home, &bin, &repo] {
            fs::create_dir_all(dir).expect("create sandbox directory");
        }
        let gitconfig = root.join("gitconfig");
        fs::write(&gitconfig, "").expect("empty global Git config");
        let capture = root.join("captured-message");
        let provider_marker = root.join("provider-started");
        // Stand-in provider: records that it ran, reads the prompt and answers with a fixed result.
        write_script(
            &bin.join("claude"),
            &format!(
                "cat >/dev/null\n: > '{}'\nprintf '%s' '{PROVIDER_JSON}'\n",
                provider_marker.display()
            ),
        );
        // Stand-in editor: keeps the buffer Git opened it with and leaves the message unchanged.
        write_script(
            &bin.join("editor"),
            &format!("cp \"$1\" '{}'\n", capture.display()),
        );
        let sandbox = Self {
            _root: root_dir,
            home,
            gitconfig,
            bin,
            repo,
            capture,
            provider_marker,
            root,
        };
        sandbox.git(&["init", "-q"]);
        sandbox.git(&["config", "user.name", "DiffNib Test"]);
        sandbox.git(&["config", "user.email", "test@example.invalid"]);
        sandbox.stage("base.txt", "base\n");
        sandbox.git(&["commit", "-q", "-m", "Base"]);
        sandbox
    }

    /// A command that runs with the sandbox's home, Git config and stand-in provider.
    fn command(&self, program: impl AsRef<OsStr>) -> Command {
        let path = format!(
            "{}:{}",
            self.bin.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let mut command = Command::new(program);
        command
            .current_dir(&self.repo)
            .env("HOME", &self.home)
            .env("GIT_CONFIG_GLOBAL", &self.gitconfig)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("PATH", path)
            .env_remove("DIFFNIB_SKIP")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE");
        command
    }

    fn git(&self, args: &[&str]) -> String {
        let output = self.command("git").args(args).output().expect("run git");
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).expect("git output is UTF-8")
    }

    fn set_config(&self, key: &str, value: &str) {
        self.git(&["config", "--local", key, value]);
    }

    fn install(&self) {
        let output = self
            .command(DIFFNIB)
            .args(["install", "--provider", "claude-code"])
            .output()
            .expect("run diffnib install");
        assert!(
            output.status.success(),
            "diffnib install failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn stage(&self, name: &str, contents: &str) {
        fs::write(self.repo.join(name), contents).expect("write staged file");
        self.git(&["add", name]);
    }

    /// Runs `git commit` with `args`. With `hooked` false, DIFFNIB_SKIP stops the hook.
    fn commit(&self, args: &[&str], hooked: bool) -> Commit {
        let _ = fs::remove_file(&self.capture);
        let mut command = self.command("git");
        command
            .arg("commit")
            .args(args)
            .env("GIT_EDITOR", self.bin.join("editor"));
        if !hooked {
            command.env("DIFFNIB_SKIP", "1");
        }
        let output = command.output().expect("run git commit");
        let buffer = fs::read_to_string(&self.capture).unwrap_or_else(|_| {
            panic!(
                "the editor was not opened: {}",
                String::from_utf8_lossy(&output.stderr)
            )
        });
        Commit { output, buffer }
    }

    /// Runs `git commit` and asserts that it created a commit with the generated subject.
    fn assert_committed(&self, args: &[&str]) -> String {
        let commit = self.commit(args, true);
        assert!(
            commit.output.status.success(),
            "commit failed: {}",
            String::from_utf8_lossy(&commit.output.stderr)
        );
        commit.buffer
    }

    /// Runs the hook on a prepared message file, as Git does, without a source argument.
    fn run_hook(&self, file: &Path) -> Output {
        self.command(DIFFNIB)
            .arg("hook")
            .arg(file)
            .output()
            .expect("run diffnib hook")
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    fn provider_started(&self) -> bool {
        self.provider_marker.exists()
    }

    fn last_subject(&self) -> String {
        self.git(&["log", "-1", "--format=%s"])
            .trim_end()
            .to_owned()
    }
}

fn write_script(path: &Path, body: &str) {
    fs::write(path, format!("#!/bin/sh\n{body}")).expect("write stand-in script");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("make script executable");
}

/// Asserts that the generated message opens the buffer, with Git's help text after it.
fn assert_message_above_help(buffer: &str, marker: &str) {
    assert!(
        buffer.starts_with(&format!("{GENERATED}\n")),
        "buffer should open with the generated message:\n{buffer}"
    );
    let help = format!("\n{marker} Please enter the commit message");
    assert!(
        buffer.contains(&help),
        "Git's help text should follow the message:\n{buffer}"
    );
}

/// The buffer from Git's scissors line to its end, including the comment marker on that line.
fn from_scissors(buffer: &str) -> &str {
    let at = buffer.find(SCISSORS).expect("buffer has a scissors line");
    &buffer[buffer[..at].rfind('\n').map_or(0, |i| i + 1)..]
}

#[test]
fn auto_comment_char_fills_message_above_git_help_text() {
    let sandbox = Sandbox::new();
    sandbox.set_config("core.commentChar", "auto");
    sandbox.install();
    sandbox.stage("a.txt", "change\n");

    let buffer = sandbox.assert_committed(&[]);

    assert_message_above_help(&buffer, "#");
    assert!(sandbox.provider_started());
    assert_eq!(sandbox.last_subject(), GENERATED);
}

#[test]
fn comment_string_fills_message_above_git_help_text() {
    let sandbox = Sandbox::new();
    sandbox.set_config("core.commentString", "//");
    sandbox.install();
    sandbox.stage("a.txt", "change\n");

    let buffer = sandbox.assert_committed(&[]);

    assert_message_above_help(&buffer, "//");
    assert!(sandbox.provider_started());
    assert_eq!(sandbox.last_subject(), GENERATED);
}

#[test]
fn verbose_commit_fills_message_and_keeps_git_diff_as_written() {
    let sandbox = Sandbox::new();
    sandbox.install();
    sandbox.stage("a.txt", "change\n");
    // Git's own buffer, written without the hook, is the reference for everything below the scissors.
    let reference = sandbox.commit(&["-v"], false).buffer;

    let buffer = sandbox.assert_committed(&["-v"]);

    assert_message_above_help(&buffer, "#");
    assert!(from_scissors(&buffer).contains("+change"));
    assert_eq!(from_scissors(&buffer), from_scissors(&reference));
    assert_eq!(sandbox.last_subject(), GENERATED);
}

#[test]
fn commit_verbose_config_gives_hook_the_same_verbose_buffer() {
    let sandbox = Sandbox::new();
    sandbox.install();
    sandbox.stage("a.txt", "change\n");
    let reference = sandbox.commit(&["-v"], false).buffer;
    sandbox.set_config("commit.verbose", "true");

    let buffer = sandbox.assert_committed(&[]);

    assert_message_above_help(&buffer, "#");
    assert_eq!(from_scissors(&buffer), from_scissors(&reference));
    assert_eq!(sandbox.last_subject(), GENERATED);
}

#[test]
fn user_text_above_git_text_is_kept_and_provider_not_started() {
    let cases = [
        Case {
            name: "auto",
            settings: &[("core.commentChar", "auto")],
            commit_args: &[],
        },
        Case {
            name: "//",
            settings: &[("core.commentString", "//")],
            commit_args: &[],
        },
        Case {
            name: "verbose",
            settings: &[],
            commit_args: &["-v"],
        },
    ];
    for Case {
        name,
        settings,
        commit_args,
    } in cases
    {
        let sandbox = Sandbox::new();
        for (key, value) in settings {
            sandbox.set_config(key, value);
        }
        sandbox.install();
        sandbox.stage("a.txt", "change\n");
        // Git's real buffer for this setting, with the user's own message placed above it.
        let git_text = sandbox.commit(commit_args, false).buffer;
        let prepared = format!("Fix the parser\n{git_text}");
        let file = sandbox.path("prepared-message");
        fs::write(&file, &prepared).expect("write prepared message");

        let output = sandbox.run_hook(&file);

        assert!(output.status.success(), "{name}: hook failed");
        assert_eq!(
            fs::read_to_string(&file).expect("read message"),
            prepared,
            "{name}: user text must not be changed"
        );
        assert!(
            !sandbox.provider_started(),
            "{name}: provider must not run for a message the user wrote"
        );
    }
}

#[test]
fn default_and_semicolon_comment_chars_still_fill_message() {
    for (setting, marker) in [(None, "#"), (Some(";"), ";")] {
        let sandbox = Sandbox::new();
        if let Some(value) = setting {
            sandbox.set_config("core.commentChar", value);
        }
        sandbox.install();
        sandbox.stage("a.txt", "change\n");

        let buffer = sandbox.assert_committed(&[]);

        assert_message_above_help(&buffer, marker);
        assert!(sandbox.provider_started(), "{marker}: provider must run");
    }
}

#[test]
fn last_comment_setting_wins_as_it_does_in_git() {
    // Git takes whichever of core.commentChar and core.commentString was set last.
    let cases = [
        (
            ("core.commentChar", ";"),
            ("core.commentString", "//"),
            "//",
        ),
        (("core.commentString", "//"), ("core.commentChar", ";"), ";"),
    ];
    for (first, second, marker) in cases {
        let sandbox = Sandbox::new();
        sandbox.set_config(first.0, first.1);
        sandbox.set_config(second.0, second.1);
        sandbox.install();
        sandbox.stage("a.txt", "change\n");

        let buffer = sandbox.assert_committed(&[]);

        assert_message_above_help(&buffer, marker);
    }
}
