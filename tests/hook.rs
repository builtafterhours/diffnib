//! Drives the built `diffnib` binary through real Git commits, with stand-in provider
//! CLIs. Each test gets its own home, Git configuration and repository, so the developer's
//! Git setup, hooks and keyring are never touched, and its commands see only the sandbox's
//! bin and tools directories as their PATH, never the PATH of the machine.
#![cfg(unix)]

use std::{
    ffi::{OsStr, OsString},
    fs,
    io::Write,
    os::unix::{
        ffi::OsStrExt,
        fs::{PermissionsExt, symlink},
    },
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};
use tempfile::TempDir;

const DIFFNIB: &str = env!("CARGO_BIN_EXE_diffnib");
const GENERATED: &str = "Generated subject";
const PROVIDER_JSON: &str =
    r#"{"is_error":false,"subtype":"success","result":"Generated subject"}"#;
/// Git's verbose-commit separator; everything from this line down is Git's diff.
const SCISSORS: &str = "------------------------ >8 ------------------------";
/// The committer identity the sandbox configures; `commit -s` writes it in its sign-off.
const COMMITTER: &str = "DiffNib Test <test@example.invalid>";

/// The programs the sandbox links from the machine into its tools directory: Git, and the
/// shell and file commands that the test scripts and hooks call. No provider CLI is among them.
const TOOLS: [&str; 8] = [
    "git", "sh", "cat", "cp", "dirname", "basename", "sed", "uname",
];

/// One throwaway world: home, Git config, a bin directory of stand-ins, a tools directory of
/// links to the machine's tools, and a repository. Its PATH is those two directories only.
struct Sandbox {
    _root: TempDir,
    home: PathBuf,
    gitconfig: PathBuf,
    /// Stand-ins and test-written scripts. Never holds a link, so writing a script here cannot
    /// overwrite a real program.
    bin: PathBuf,
    /// Links to the machine's real tools, listed in `TOOLS`; nothing else.
    tools: PathBuf,
    repo: PathBuf,
    capture: PathBuf,
    provider_marker: PathBuf,
    provider_reply: PathBuf,
    provider_prompt: PathBuf,
    provider_args: PathBuf,
    root: PathBuf,
}

/// One way of configuring Git under which the user's own message must be kept.
struct Case {
    name: &'static str,
    settings: &'static [(&'static str, &'static str)],
    commit_args: &'static [&'static str],
    /// What is above Git's own text when the hook runs.
    text: &'static str,
}

/// The result of `git commit`, and the buffer its editor was given. `buffer` is lossy text for
/// assertions; `raw` holds the bytes as they were.
struct Commit {
    output: Output,
    buffer: String,
    raw: Vec<u8>,
}

impl Sandbox {
    fn new() -> Self {
        let root_dir = TempDir::new().expect("temporary directory");
        let root = root_dir.path().to_path_buf();
        let (home, bin, tools, repo) = (
            root.join("home"),
            root.join("bin"),
            root.join("tools"),
            root.join("repo"),
        );
        for dir in [&home, &bin, &tools, &repo] {
            fs::create_dir_all(dir).expect("create sandbox directory");
        }
        // Linked before any command runs, so that PATH holds only these links.
        for name in TOOLS {
            symlink(real_tool(name), tools.join(name)).expect("link a tool into the sandbox");
        }
        let gitconfig = root.join("gitconfig");
        fs::write(&gitconfig, "").expect("empty global Git config");
        let capture = root.join("captured-message");
        let provider_marker = root.join("provider-started");
        let provider_reply = root.join("provider-reply");
        let provider_prompt = root.join("provider-prompt");
        let provider_args = root.join("provider-args");
        fs::write(&provider_reply, PROVIDER_JSON).expect("default provider reply");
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
            tools,
            repo,
            capture,
            provider_marker,
            provider_reply,
            provider_prompt,
            provider_args,
            root,
        };
        // Stand-in provider: answers with the reply file, which tests replace through
        // `provider_replies`.
        let reply = format!("cat '{}'\n", sandbox.provider_reply.display());
        sandbox.write_stand_in("claude", &reply);
        sandbox.git(&["init", "-q", "--template="]);
        sandbox.git(&["config", "user.name", "DiffNib Test"]);
        sandbox.git(&["config", "user.email", "test@example.invalid"]);
        sandbox.stage("base.txt", "base\n");
        sandbox.git(&["commit", "-q", "-m", "Base"]);
        sandbox
    }

    /// A command that runs with the sandbox's home, Git config and its PATH.
    fn command(&self, program: impl AsRef<OsStr>) -> Command {
        self.command_with_path(program, &self.search_path())
    }

    /// The PATH of every sandbox command: the bin directory, then the tools directory. The
    /// machine's PATH is never used, so a provider CLI installed there cannot be started, even
    /// when a stand-in in bin exists but cannot be executed. A colon in the bin or tools path
    /// (from TMPDIR) would split it into more than one entry, so `join_paths` refuses it and the
    /// test stops here, before it starts anything.
    fn search_path(&self) -> OsString {
        std::env::join_paths([&self.bin, &self.tools])
            .expect("the temporary directory cannot be used in PATH: its name contains a colon")
    }

    /// Like `command`, but with `path` as the whole PATH, for a test that must leave a provider out.
    fn command_with_path(&self, program: impl AsRef<OsStr>, path: &OsStr) -> Command {
        let mut command = Command::new(program);
        // Inherited Git settings (command-scope configuration, repository paths, templates) would
        // point the test at something outside the sandbox.
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("GIT_") {
                command.env_remove(name);
            }
        }
        command
            .current_dir(&self.repo)
            .env("HOME", &self.home)
            .env("GIT_CONFIG_GLOBAL", &self.gitconfig)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("XDG_CONFIG_HOME", self.home.join(".config"))
            .env("LC_ALL", "C")
            .env("PATH", path)
            .env_remove("DIFFNIB_SKIP");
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

    /// Sets a value in the sandbox's global Git configuration.
    fn set_global_config(&self, key: &str, value: &str) {
        self.git(&["config", "--global", key, value]);
    }

    /// Runs `diffnib install` with `args`, without asserting the result.
    fn run_install(&self, args: &[&str]) -> Output {
        self.command(DIFFNIB)
            .arg("install")
            .args(args)
            .output()
            .expect("run diffnib install")
    }

    fn hook_path(&self) -> PathBuf {
        self.repo.join(".git/hooks/prepare-commit-msg")
    }

    fn config_bytes(&self) -> Vec<u8> {
        fs::read(self.repo.join(".git/config")).expect("read the repository's Git configuration")
    }

    /// Installs a hook of the user's own that writes `text` above Git's buffer, keeps a copy of the
    /// result as `before-diffnib`, and then runs DiffNib's hook as the documentation describes.
    fn chain_after(&self, text: impl AsRef<[u8]>) {
        let (added, before) = (self.path("chained-text"), self.path("before-diffnib"));
        fs::write(&added, text).expect("write chained text");
        let hooks = self.repo.join(".git/hooks");
        fs::create_dir_all(&hooks).expect("create hooks directory");
        write_script(
            &hooks.join("prepare-commit-msg"),
            &format!(
                "cat '{}' \"$1\" > '{before}' && cat '{before}' > \"$1\"\nexec '{DIFFNIB}' hook \"$@\"\n",
                added.display(),
                before = before.display()
            ),
        );
    }

    fn stage(&self, name: &str, contents: impl AsRef<[u8]>) {
        fs::write(self.repo.join(name), contents).expect("write staged file");
        self.git(&["add", name]);
    }

    /// Runs `git commit` with `args`. With `hooked` false, DIFFNIB_SKIP stops the hook.
    fn commit(&self, args: &[&str], hooked: bool) -> Commit {
        self.commit_os(&os_args(args), hooked)
    }

    /// Like `commit`, for arguments that need not be UTF-8, such as a Latin-1 `--author`.
    fn commit_os(&self, args: &[&OsStr], hooked: bool) -> Commit {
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
        let raw = fs::read(&self.capture).unwrap_or_else(|_| {
            panic!(
                "the editor was not opened: {}",
                String::from_utf8_lossy(&output.stderr)
            )
        });
        let buffer = String::from_utf8_lossy(&raw).into_owned();
        Commit {
            output,
            buffer,
            raw,
        }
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

    /// Git's own buffer for `git commit args`, with the hook skipped. The editor copies the buffer
    /// and then fails, so Git aborts and the staged change stays for the next commit. A `commit -s`
    /// buffer cannot be read from a normal commit: Git ignores the sign-off when it checks for an
    /// empty message, so it would abort without an editor run that keeps the buffer.
    fn git_buffer(&self, args: &[&str]) -> Commit {
        self.git_buffer_os(&os_args(args))
    }

    /// Like `git_buffer`, for arguments that need not be UTF-8.
    fn git_buffer_os(&self, args: &[&OsStr]) -> Commit {
        let _ = fs::remove_file(&self.capture);
        let editor = self.bin.join("abort-editor");
        write_script(
            &editor,
            &format!("cp \"$1\" '{}'\nexit 1\n", self.capture.display()),
        );
        let output = self
            .command("git")
            .arg("commit")
            .args(args)
            .env("GIT_EDITOR", &editor)
            .env("DIFFNIB_SKIP", "1")
            .output()
            .expect("run git commit");
        assert!(
            !output.status.success(),
            "git commit {args:?} should abort so nothing is committed"
        );
        let raw = fs::read(&self.capture).unwrap_or_else(|_| {
            panic!(
                "the editor was not opened: {}",
                String::from_utf8_lossy(&output.stderr)
            )
        });
        let buffer = String::from_utf8_lossy(&raw).into_owned();
        Commit {
            output,
            buffer,
            raw,
        }
    }

    /// Adds a commit to the current branch whose message is `message` exactly as given. It is written
    /// straight to the object database, so Git does not re-encode it, and no `encoding` header is set.
    fn commit_raw_message(&self, message: &[u8]) {
        let tree = self.git(&["rev-parse", "HEAD^{tree}"]);
        let parent = self.git(&["rev-parse", "HEAD"]);
        let ident = "DiffNib Test <test@example.invalid> 1700000000 +0000";
        let mut object = format!(
            "tree {}\nparent {}\nauthor {ident}\ncommitter {ident}\n\n",
            tree.trim(),
            parent.trim()
        )
        .into_bytes();
        object.extend_from_slice(message);
        let mut child = self
            .command("git")
            .args(["hash-object", "-t", "commit", "-w", "--stdin"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("run git hash-object");
        child
            .stdin
            .take()
            .expect("git hash-object stdin")
            .write_all(&object)
            .expect("write commit object");
        let output = child.wait_with_output().expect("wait for git hash-object");
        assert!(
            output.status.success(),
            "git hash-object failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let sha = String::from_utf8(output.stdout).expect("object name is UTF-8");
        self.git(&["update-ref", "HEAD", sha.trim()]);
    }

    /// Makes the stand-in provider answer the next generation with `text`.
    fn provider_replies(&self, text: &str) {
        let reply = serde_json::json!({"is_error": false, "subtype": "success", "result": text});
        fs::write(&self.provider_reply, reply.to_string()).expect("write provider reply");
    }

    /// Writes the stand-in for the provider CLI `name` into the bin directory. Before `reply` runs,
    /// it stores the prompt, marks that it ran and records its arguments: one NUL-terminated record
    /// per argument, so an empty argument (`--tools ""`) is kept and a missing one is not.
    fn write_stand_in(&self, name: &str, reply: &str) {
        write_script(
            &self.bin.join(name),
            &format!(
                "cat > '{}'\n: > '{}'\nprintf '%s\\0' \"$@\" > '{}'\n{reply}",
                self.provider_prompt.display(),
                self.provider_marker.display(),
                self.provider_args.display()
            ),
        );
    }

    /// Replaces the stand-in provider with `body`, for tests where it must not read its input. It
    /// still records that it ran, so `provider_started` reports it.
    fn replace_provider(&self, body: &str) {
        write_script(
            &self.bin.join("claude"),
            &format!(": > '{}'\n{body}", self.provider_marker.display()),
        );
    }

    /// The prompt the stand-in provider was last sent.
    fn provider_prompt(&self) -> String {
        fs::read_to_string(&self.provider_prompt).expect("the provider was sent a prompt")
    }

    /// The arguments the stand-in provider was last started with, one string for each.
    fn provider_args(&self) -> Vec<String> {
        let recorded = fs::read_to_string(&self.provider_args)
            .expect("the provider was started and its arguments recorded");
        recorded.split_terminator('\0').map(str::to_owned).collect()
    }

    /// The JSON context at the end of the prompt, decoded. Its `staged_diff` is the text sent.
    fn prompt_context(&self) -> serde_json::Value {
        let prompt = self.provider_prompt();
        let start = prompt
            .rfind("\n{")
            .expect("the prompt ends with a JSON object");
        serde_json::from_str(&prompt[start + 1..]).expect("the prompt's JSON context")
    }

    /// Runs `diffnib generate` on the staged change, with the stand-in provider's reply.
    fn generate(&self) -> Output {
        self.generate_from(&self.repo)
    }

    /// Runs `diffnib generate` from `dir`, which may be a subdirectory of the repository.
    fn generate_from(&self, dir: &Path) -> Output {
        self.command(DIFFNIB)
            .arg("generate")
            .current_dir(dir)
            .output()
            .expect("run diffnib generate")
    }

    /// Runs the hook on a prepared message file, as Git does, without a source argument.
    fn run_hook(&self, file: &Path) -> Output {
        self.command(DIFFNIB)
            .arg("hook")
            .arg(file)
            .output()
            .expect("run diffnib hook")
    }

    /// Runs the hook on a prepared message file as Git does for an author named `name` and `email`:
    /// Git gives the author to the hook in the `GIT_AUTHOR_*` variables, which `--author` sets.
    fn run_hook_for_author(&self, file: &Path, name: &[u8], email: &str) -> Output {
        self.command(DIFFNIB)
            .arg("hook")
            .arg(file)
            .env("GIT_AUTHOR_NAME", OsStr::from_bytes(name))
            .env("GIT_AUTHOR_EMAIL", email)
            .output()
            .expect("run diffnib hook")
    }

    /// Whether the installed Git reads core.commentString; versions before 2.45 ignore it.
    fn git_reads_comment_string(&self) -> bool {
        let version = self.git(&["version"]);
        let mut parts = version
            .trim_start_matches("git version ")
            .split('.')
            .map(|part| part.trim().parse::<u32>().unwrap_or(0));
        (parts.next(), parts.next()) >= (Some(2), Some(45))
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

fn os_args<'a>(args: &[&'a str]) -> Vec<&'a OsStr> {
    args.iter().map(|arg| OsStr::new(*arg)).collect()
}

/// Whether `needle` occurs in `haystack`, byte for byte.
fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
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

/// Git's sign-off line for `identity`, with its line ending.
fn sign_off_line(identity: &str) -> String {
    format!("Signed-off-by: {identity}\n")
}

/// Asserts that the generated message opens the buffer and Git's sign-off for `identity` follows it.
fn assert_message_above_sign_off(buffer: &str, identity: &str) {
    assert!(
        buffer.starts_with(&format!("{GENERATED}\n")),
        "buffer should open with the generated message:\n{buffer}"
    );
    assert!(
        buffer.contains(&format!("\n{}", sign_off_line(identity))),
        "Git's sign-off should follow the message:\n{buffer}"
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
    // Git keeps trailing whitespace, so "auto " is a marker of its own and not "auto".
    for value in ["//", "// ", "auto ", "  "] {
        let sandbox = Sandbox::new();
        sandbox.set_config("core.commentString", value);
        sandbox.install();
        sandbox.stage("a.txt", "change\n");
        let marker = if sandbox.git_reads_comment_string() {
            value
        } else {
            "#"
        };

        let buffer = sandbox.assert_committed(&[]);

        assert_message_above_help(&buffer, marker);
        assert!(sandbox.provider_started(), "{value:?}: provider must run");
        assert_eq!(sandbox.last_subject(), GENERATED, "{value:?}");
    }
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
fn verbose_commit_fills_message_when_the_diff_starts_with_a_submodule() {
    let sandbox = Sandbox::new();
    sandbox.install();
    // The repository serves as its own submodule; Git needs leave to clone from a local path.
    let source = sandbox.repo.to_str().expect("UTF-8 path");
    let allow = "protocol.file.allow=always";
    sandbox.git(&["-c", allow, "submodule", "--quiet", "add", source, "a-sub"]);
    sandbox.git(&["commit", "-q", "-m", "Add submodule"]);
    let (name, email) = ("user.name=DiffNib Test", "user.email=test@example.invalid");
    let next = ["commit", "-q", "--allow-empty", "-m", "Next"];
    sandbox.git(&[&["-C", "a-sub", "-c", name, "-c", email], &next[..]].concat());
    sandbox.git(&["add", "a-sub"]);
    sandbox.stage("b.txt", "change\n");
    sandbox.set_config("diff.submodule", "log");
    let reference = sandbox.commit(&["-v"], false).buffer;
    let first = from_scissors(&reference)
        .lines()
        .find(|line| !line.starts_with('#'));
    assert!(
        first.is_some_and(|line| line.starts_with("Submodule a-sub ")),
        "{reference}"
    );

    let buffer = sandbox.assert_committed(&["-v"]);

    assert_message_above_help(&buffer, "#");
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
fn signed_off_commit_fills_message_above_git_sign_off() {
    type Settings = &'static [(&'static str, &'static str)];
    // Each case: the committer's name as bytes, the Git settings and the commit arguments. The
    // sign-off names the committer, not --author. A name may hold accents, double spaces or, with
    // i18n.commitEncoding=ISO-8859-1, bytes that are not UTF-8, so the sign-off is compared as bytes.
    let cases: [(&[u8], Settings, &[&str]); 5] = [
        (b"DiffNib Test", &[], &["-s"]),
        ("Zoë  Tést".as_bytes(), &[], &["-s"]),
        (
            b"Jos\xe9",
            &[("i18n.commitEncoding", "ISO-8859-1")],
            &["-s"],
        ),
        (b"DiffNib Test", &[("commit.status", "false")], &["-s"]),
        (
            b"DiffNib Test",
            &[],
            &["-s", "--author=Other <other@example.invalid>"],
        ),
    ];
    for (name, settings, args) in cases {
        let sandbox = Sandbox::new();
        for (key, value) in settings {
            sandbox.set_config(key, value);
        }
        // Git's name is set as its own bytes, which need not be UTF-8.
        let set = sandbox
            .command("git")
            .args(["config", "--local", "user.name"])
            .arg(OsStr::from_bytes(name))
            .status()
            .expect("set the committer name");
        assert!(set.success());
        sandbox.install();
        sandbox.stage("a.txt", "change\n");
        let mut identity = name.to_vec();
        identity.extend_from_slice(b" <test@example.invalid>");
        let mut sign_off = b"\nSigned-off-by: ".to_vec();
        sign_off.extend_from_slice(&identity);
        sign_off.push(b'\n');

        let commit = sandbox.commit(args, true);

        assert!(
            commit.output.status.success(),
            "{name:?}: commit failed: {}",
            String::from_utf8_lossy(&commit.output.stderr)
        );
        assert!(
            commit.raw.starts_with(format!("{GENERATED}\n").as_bytes()),
            "{name:?}: the generated message must open the buffer:\n{}",
            commit.buffer
        );
        assert!(
            commit
                .raw
                .windows(sign_off.len())
                .any(|window| window == sign_off),
            "{name:?}: Git's sign-off must be kept byte for byte:\n{}",
            commit.buffer
        );
        if settings.contains(&("commit.status", "false")) {
            // With commit.status off, nothing follows the sign-off.
            assert!(
                commit.raw.ends_with(&sign_off),
                "{name:?}:\n{}",
                commit.buffer
            );
        }
        assert!(sandbox.provider_started(), "{name:?}: provider must run");
        assert_eq!(sandbox.last_subject(), GENERATED, "{name:?}");
        // Git's trailer parser reads the sign-off; valueonly ends each value with a blank line.
        let trailer = sandbox
            .command("git")
            .args([
                "log",
                "-1",
                "--format=%(trailers:key=Signed-off-by,valueonly)",
            ])
            .output()
            .expect("run git log");
        assert!(trailer.status.success());
        assert_eq!(
            trailer.stdout.trim_ascii_end(),
            identity.as_slice(),
            "{name:?}: Git must read the committer's sign-off as a trailer"
        );
    }
}

#[test]
fn marker_that_begins_a_sign_off_still_fills_plain_and_signed_off_commits() {
    // A marker that holds a letter counts only as a whole comment line. Git's own lines under
    // it, the help text here, must still be recognised for a plain commit and for a signed-off one.
    // With whitespace cleanup Git keeps the help text in the saved message, so the trailer is
    // checked by the other cases, not here.
    let cases: [(&str, &str, &[&str]); 4] = [
        ("core.commentChar", "S", &[]),
        ("core.commentChar", "S", &["-s"]),
        ("core.commentString", "Signed-", &[]),
        ("core.commentString", "Signed-", &["-s"]),
    ];
    for (key, marker, args) in cases {
        let sandbox = Sandbox::new();
        if key == "core.commentString" && !sandbox.git_reads_comment_string() {
            continue;
        }
        sandbox.set_config(key, marker);
        sandbox.set_config("commit.cleanup", "whitespace");
        sandbox.install();
        sandbox.stage("a.txt", "change\n");

        let buffer = sandbox.assert_committed(args);

        assert!(
            buffer.starts_with(&format!("{GENERATED}\n")),
            "{marker} {args:?}:\n{buffer}"
        );
        assert!(
            buffer.contains(&format!("\n{marker} Please enter")),
            "{marker} {args:?}:\n{buffer}"
        );
        if args.contains(&"-s") {
            assert!(
                buffer.contains(&format!("\n{}", sign_off_line(COMMITTER))),
                "{marker} {args:?}: Git's sign-off must be kept:\n{buffer}"
            );
        }
        assert!(
            sandbox.provider_started(),
            "{marker} {args:?}: provider must run"
        );
        assert_eq!(sandbox.last_subject(), GENERATED, "{marker} {args:?}");
    }
}

#[test]
fn signed_off_verbose_commit_fills_message_and_keeps_git_footer() {
    let sandbox = Sandbox::new();
    sandbox.install();
    sandbox.stage("a.txt", "change\n");
    let reference = sandbox.git_buffer(&["-s", "-v"]).buffer;

    let buffer = sandbox.assert_committed(&["-s", "-v"]);

    assert_message_above_sign_off(&buffer, COMMITTER);
    assert!(from_scissors(&buffer).contains("+change"));
    assert_eq!(from_scissors(&buffer), from_scissors(&reference));
    assert_eq!(sandbox.last_subject(), GENERATED);
}

#[test]
fn signed_off_buffer_with_other_text_is_kept_and_provider_not_started() {
    type Change = fn(&str) -> String;
    type Settings = &'static [(&'static str, &'static str)];
    // Each case: the Git settings, the commit arguments that give Git's real buffer, and how that
    // buffer is changed. Each changed buffer must differ from the plain `commit -s` buffer, so no
    // replace is a no-op.
    let none: Settings = &[];
    // A comment character that begins "Signed-off-by", with whitespace cleanup, which keeps
    // comment lines: the sign-off lines then look like comments unless they are told apart.
    let overlap: Settings = &[("core.commentChar", "S"), ("commit.cleanup", "whitespace")];
    let signed: Settings = &[
        ("core.commentString", "Signed-"),
        ("commit.cleanup", "whitespace"),
    ];
    let signed_off_by: Settings = &[
        ("core.commentString", "Signed-off-by:"),
        ("commit.cleanup", "whitespace"),
    ];
    let reviewed: Settings = &[("core.commentString", "Reviewed-")];
    let other_sign_off: &[&str] = &[
        "-s",
        "--trailer",
        "Signed-off-by: Other <other@example.invalid>",
    ];
    let cases: [(&str, Settings, &[&str], Change); 8] = [
        ("subject above the sign-off", none, &["-s"], |git| {
            format!("Fix the parser\n{git}")
        }),
        (
            "second trailer directly below the sign-off",
            none,
            &[
                "-s",
                "--trailer",
                "Reviewed-by: Reviewer <reviewer@example.invalid>",
            ],
            |git| git.to_owned(),
        ),
        (
            "sign-off by someone else in its place",
            none,
            &["-s"],
            |git| {
                git.replacen(
                    &sign_off_line(COMMITTER),
                    &sign_off_line("Other <other@example.invalid>"),
                    1,
                )
            },
        ),
        (
            "text after the blank line below the sign-off",
            none,
            &["-s"],
            |git| {
                let sign_off = sign_off_line(COMMITTER);
                git.replacen(
                    &format!("{sign_off}\n"),
                    &format!("{sign_off}\nBody text\n"),
                    1,
                )
            },
        ),
        (
            "another sign-off under a comment character that begins it",
            overlap,
            other_sign_off,
            |git| git.to_owned(),
        ),
        (
            "another sign-off under a marker that begins it and ends in punctuation",
            signed,
            other_sign_off,
            |git| git.to_owned(),
        ),
        (
            "another sign-off under a marker that is its whole key",
            signed_off_by,
            other_sign_off,
            |git| git.to_owned(),
        ),
        (
            "another trailer under a marker that begins it",
            reviewed,
            &["--trailer", "Reviewed-by: Other <other@example.invalid>"],
            |git| git.to_owned(),
        ),
    ];
    for (name, settings, args, change) in cases {
        let sandbox = Sandbox::new();
        // Git before 2.45 ignores core.commentString, so the marker would not overlap.
        if settings.iter().any(|(key, _)| *key == "core.commentString")
            && !sandbox.git_reads_comment_string()
        {
            continue;
        }
        for (key, value) in settings {
            sandbox.set_config(key, value);
        }
        sandbox.install();
        sandbox.stage("a.txt", "change\n");
        let plain = sandbox.git_buffer(&["-s"]).buffer;
        let git_text = sandbox.git_buffer(args).buffer;
        let prepared = change(&git_text);
        assert_ne!(prepared, plain, "{name}: the case must change Git's buffer");
        let file = sandbox.path("prepared-message");
        fs::write(&file, &prepared).expect("write prepared message");

        let output = sandbox.run_hook(&file);

        assert!(output.status.success(), "{name}: hook failed");
        assert_eq!(
            fs::read_to_string(&file).expect("read message"),
            prepared,
            "{name}: the user's text must not be changed"
        );
        assert!(
            !sandbox.provider_started(),
            "{name}: provider must not run for a message the user wrote"
        );
    }
}

#[test]
fn latin1_author_named_in_git_help_text_fills_message_for_every_form() {
    // With an author other than the committer, Git's help text names the author with the bytes of
    // a Latin-1 name, after a bare comment line. Each commit form must still be filled in, and the
    // commit must keep the author's bytes.
    let author: &[u8] = b"Jos\xe9 <other@example.invalid>";
    let author_arg = [b"--author=".as_slice(), author].concat();
    let cases: [&[&str]; 4] = [&[], &["-v"], &["-s"], &["-s", "-v"]];
    for args in cases {
        let sandbox = Sandbox::new();
        sandbox.set_config("i18n.commitEncoding", "ISO-8859-1");
        sandbox.install();
        sandbox.stage("a.txt", "change\n");
        let mut all_args = os_args(args);
        all_args.push(OsStr::from_bytes(&author_arg));

        let commit = sandbox.commit_os(&all_args, true);

        assert!(
            commit.output.status.success(),
            "{args:?}: commit failed: {}",
            String::from_utf8_lossy(&commit.output.stderr)
        );
        assert!(
            commit.raw.starts_with(format!("{GENERATED}\n").as_bytes()),
            "{args:?}: the generated message must open the buffer:\n{}",
            commit.buffer
        );
        assert!(
            contains_bytes(&commit.raw, author),
            "{args:?}: Git's help text should name the author:\n{}",
            commit.buffer
        );
        assert!(sandbox.provider_started(), "{args:?}: provider must run");
        assert_eq!(sandbox.last_subject(), GENERATED, "{args:?}");
        let object = sandbox
            .command("git")
            .args(["cat-file", "commit", "HEAD"])
            .output()
            .expect("run git cat-file");
        assert!(object.status.success(), "{args:?}: git cat-file failed");
        assert!(
            contains_bytes(&object.stdout, &[b"author ", author].concat()),
            "{args:?}: the commit must keep the author's raw name"
        );
        if args.contains(&"-s") {
            let trailer = sandbox
                .command("git")
                .args([
                    "log",
                    "-1",
                    "--format=%(trailers:key=Signed-off-by,valueonly)",
                ])
                .output()
                .expect("run git log");
            assert!(trailer.status.success());
            assert_eq!(
                trailer.stdout.trim_ascii_end(),
                COMMITTER.as_bytes(),
                "{args:?}: Git must read the committer's sign-off as a trailer"
            );
        }
    }
}

/// Replaces the first occurrence of `from` in `bytes` with `to`.
fn replace_once(bytes: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
    let at = bytes
        .windows(from.len())
        .position(|window| window == from)
        .expect("the text to replace");
    [&bytes[..at], to, &bytes[at + from.len()..]].concat()
}

#[test]
fn undecodable_comment_lines_that_are_not_git_author_line_are_kept() {
    // Git's buffer for a Latin-1 author, changed in three ways: a Latin-1 comment line that is not the
    // author's line is added, a Latin-1 line that is not a comment is added, or the bare comment line
    // above the author's line is removed. Each changed buffer must be kept byte for byte, with no
    // provider run.
    let author: &[u8] = b"Jos\xe9 <other@example.invalid>";
    let author_arg = [b"--author=".as_slice(), author].concat();
    let cases: [&[&str]; 3] = [&[], &["-v"], &["-s"]];
    let changes: [(&str, &[u8], &[u8]); 5] = [
        (
            "an undecodable comment line that is not the author's",
            b"\n#\n# Author:",
            b"\n#\n# Caf\xe9 au lait\n#\n# Author:",
        ),
        (
            "an undecodable comment line under a bare marker, with another name and the author's email",
            b"\n#\n# Author:",
            b"\n#\n# Ren\xe9 <other@example.invalid>\n#\n# Author:",
        ),
        (
            "an undecodable comment line under a bare marker, with a longer name that ends in the author's",
            b"\n#\n# Author:",
            b"\n#\n# Dr Jos\xe9 <other@example.invalid>\n#\n# Author:",
        ),
        (
            "an undecodable line that is not a comment",
            b"# Please enter",
            b"Caf\xe9 au lait\n# Please enter",
        ),
        (
            "the author's line without the bare comment line above it",
            b"\n#\n# Author:",
            b"\n# Author:",
        ),
    ];
    for args in cases {
        for (name, from, to) in changes {
            let sandbox = Sandbox::new();
            sandbox.set_config("i18n.commitEncoding", "ISO-8859-1");
            sandbox.install();
            sandbox.stage("a.txt", "change\n");
            let mut all_args = os_args(args);
            all_args.push(OsStr::from_bytes(&author_arg));
            let git_text = sandbox.git_buffer_os(&all_args).raw;
            assert!(
                contains_bytes(&git_text, author),
                "{args:?}: Git's buffer should name the author"
            );
            let prepared = replace_once(&git_text, from, to);
            assert_ne!(
                prepared, git_text,
                "{args:?}: the case must change Git's buffer"
            );
            let file = sandbox.path("prepared-message");
            fs::write(&file, &prepared).expect("write prepared message");

            let output = sandbox.run_hook_for_author(&file, b"Jos\xe9", "other@example.invalid");

            assert!(output.status.success(), "{args:?} {name}: hook failed");
            assert_eq!(
                fs::read(&file).expect("read message"),
                prepared,
                "{args:?} {name}: the buffer must not be changed"
            );
            assert!(
                !sandbox.provider_started(),
                "{args:?} {name}: provider must not run"
            );
        }
    }
}

#[test]
fn author_line_with_full_width_colon_label_fills_message() {
    // Git's Chinese translations end the author label with a full-width colon, U+FF1A, then spaces.
    // The author line must still be recognised, so the message is filled in.
    let author: &[u8] = b"Jos\xe9 <other@example.invalid>";
    let author_arg = [b"--author=".as_slice(), author].concat();
    let sandbox = Sandbox::new();
    sandbox.set_config("i18n.commitEncoding", "ISO-8859-1");
    sandbox.install();
    sandbox.stage("a.txt", "change\n");
    let mut all_args = os_args(&[]);
    all_args.push(OsStr::from_bytes(&author_arg));
    let git_text = sandbox.git_buffer_os(&all_args).raw;
    let prepared = replace_once(
        &git_text,
        b"# Author:",
        "# \u{4f5c}\u{8005}\u{ff1a}".as_bytes(),
    );
    assert!(contains_bytes(&prepared, author));
    let file = sandbox.path("prepared-message");
    fs::write(&file, &prepared).expect("write prepared message");

    let output = sandbox.run_hook_for_author(&file, b"Jos\xe9", "other@example.invalid");

    assert!(output.status.success(), "hook failed");
    let filled = fs::read(&file).expect("read message");
    assert!(
        filled.starts_with(format!("{GENERATED}\n").as_bytes()),
        "the generated message must open the buffer:\n{}",
        String::from_utf8_lossy(&filled)
    );
    assert!(sandbox.provider_started(), "provider must run");
}

#[test]
fn author_lookalike_chained_above_git_help_text_is_kept_in_a_real_commit() {
    // A chained hook writes a comment under a bare marker: another name with the author's email, or
    // the author's exact identity after a colon but not separated from it by spaces alone, as Git does.
    // With whitespace cleanup Git keeps comments, so the editor must get the buffer exactly as the
    // chained hook left it, and no provider may run.
    let author: &[u8] = b"Jos\xe9 <other@example.invalid>";
    let author_arg = [b"--author=".as_slice(), author].concat();
    let lookalikes: [&[u8]; 7] = [
        b"# Ren\xe9 <other@example.invalid>",
        b"# Dr Jos\xe9 <other@example.invalid>",
        b"# Reviewed by:Jos\xe9 <other@example.invalid>",
        b"# Reviewed by:\tJos\xe9 <other@example.invalid>",
        b"# Reviewed by: \tJos\xe9 <other@example.invalid>",
        b"# Reviewed by:\t Jos\xe9 <other@example.invalid>",
        // The same tab after a full-width colon, U+FF1A.
        b"# Reviewed by\xef\xbc\x9a\tJos\xe9 <other@example.invalid>",
    ];
    let cases: [&[&str]; 2] = [&[], &["-v"]];
    for lookalike in lookalikes {
        for args in cases {
            let sandbox = Sandbox::new();
            sandbox.set_config("i18n.commitEncoding", "ISO-8859-1");
            sandbox.set_config("commit.cleanup", "whitespace");
            sandbox.install();
            sandbox.stage("a.txt", "change\n");
            let text = [b"\n#\n".as_slice(), lookalike, b"\n"].concat();
            sandbox.chain_after(&text);
            let mut all_args = os_args(args);
            all_args.push(OsStr::from_bytes(&author_arg));

            let commit = sandbox.commit_os(&all_args, true);

            assert!(
                commit.output.status.success(),
                "{args:?} {lookalike:?}: commit failed: {}",
                String::from_utf8_lossy(&commit.output.stderr)
            );
            let before = fs::read(sandbox.path("before-diffnib")).expect("read copy");
            assert!(before.starts_with(&text), "{args:?} {lookalike:?}");
            assert_eq!(
                commit.raw, before,
                "{args:?} {lookalike:?}: the buffer must not be changed"
            );
            assert!(
                !sandbox.provider_started(),
                "{args:?} {lookalike:?}: provider must not run"
            );
        }
    }
}

#[test]
fn user_text_above_git_text_is_kept_and_provider_not_started() {
    let cases = [
        Case {
            name: "auto",
            settings: &[("core.commentChar", "auto")],
            commit_args: &[],
            text: "Fix the parser\n",
        },
        Case {
            name: "//",
            settings: &[("core.commentString", "//")],
            commit_args: &[],
            text: "Fix the parser\n",
        },
        Case {
            name: "verbose",
            settings: &[],
            commit_args: &["-v"],
            text: "Fix the parser\n",
        },
        Case {
            name: "only the trimmed marker",
            settings: &[("core.commentString", "// ")],
            commit_args: &[],
            text: "//example\n",
        },
        Case {
            name: "scissors lookalike without Git's space",
            settings: &[],
            commit_args: &["-v"],
            text: "#------------------------ >8 ------------------------\nFix the parser\n",
        },
        Case {
            name: "scissors lookalike with trailing space",
            settings: &[],
            commit_args: &["-v"],
            text: "# ------------------------ >8 ------------------------ \nFix the parser\n",
        },
        Case {
            // A line of the user's text that begins with the comment character is not a comment.
            name: "user text beginning with the comment character",
            settings: &[("core.commentChar", "S"), ("commit.cleanup", "whitespace")],
            commit_args: &[],
            text: "\nSubject line\n",
        },
    ];
    for Case {
        name,
        settings,
        commit_args,
        text,
    } in cases
    {
        let sandbox = Sandbox::new();
        for (key, value) in settings {
            sandbox.set_config(key, value);
        }
        sandbox.install();
        sandbox.stage("a.txt", "change\n");
        // Git's real buffer for this setting, with the user's own message placed above it. The
        // buffer comes from an editor that fails: with some settings Git would commit a non-empty
        // buffer, and the staged change the hook needs would be gone.
        let git_text = sandbox.git_buffer(commit_args).buffer;
        let prepared = format!("{text}{git_text}");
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
fn text_git_would_commit_is_kept_when_a_chained_hook_writes_it() {
    let diff_subject = "diff --no-index should preserve a user subject";
    // Each case: the cleanup mode, commit arguments, what the chained hook writes above the
    // subject, and the subject.
    let cases: [(&str, &[&str], String, &str); 6] = [
        (
            "strip",
            &[],
            format!("// {SCISSORS}\n"),
            "User-written subject",
        ),
        ("strip", &[], format!("// {SCISSORS}\n"), diff_subject),
        // An empty first line, as in Git's own buffer, but no guidance after the scissors line.
        ("strip", &[], format!("\n// {SCISSORS}\n"), diff_subject),
        // A comment after the scissors line, but no empty first line.
        (
            "strip",
            &[],
            format!("// {SCISSORS}\n// Note\n"),
            diff_subject,
        ),
        // Not Git's scissors line: the space after the marker is missing.
        (
            "strip",
            &["-v"],
            format!("//{SCISSORS}\n"),
            "User-written subject",
        ),
        ("whitespace", &[], String::new(), "// User-written subject"),
    ];
    for (cleanup, commit_args, above, subject) in cases {
        let text = format!("{above}{subject}\n");
        let sandbox = Sandbox::new();
        sandbox.set_config("core.commentString", "//");
        sandbox.set_config("commit.cleanup", cleanup);
        sandbox.stage("a.txt", "change\n");
        sandbox.chain_after(&text);

        let buffer = sandbox.assert_committed(commit_args);

        let before = fs::read_to_string(sandbox.path("before-diffnib")).expect("read copy");
        assert!(before.starts_with(&text), "{text:?}: {before}");
        assert_eq!(buffer, before, "{text:?}: user text must not be changed");
        assert!(!sandbox.provider_started(), "{text:?}: provider ran");
        let message = sandbox.git(&["log", "-1", "--format=%B"]);
        assert!(message.contains(subject), "{text:?}: {message}");
    }
}

#[test]
fn chained_hook_comment_does_not_stop_generation() {
    let sandbox = Sandbox::new();
    sandbox.stage("a.txt", "change\n");
    sandbox.chain_after("# Written by another hook\n");

    let buffer = sandbox.assert_committed(&[]);

    assert!(buffer.starts_with(&format!("{GENERATED}\n\n# Written by another hook\n")));
    assert_eq!(sandbox.last_subject(), GENERATED);
}

#[test]
fn verbose_commit_with_scissors_cleanup_fills_message() {
    let sandbox = Sandbox::new();
    sandbox.set_config("commit.cleanup", "scissors");
    sandbox.install();
    sandbox.stage("a.txt", "change\n");
    let reference = sandbox.commit(&["-v"], false).buffer;

    let buffer = sandbox.assert_committed(&["-v"]);

    assert!(buffer.starts_with(&format!("{GENERATED}\n")), "{buffer}");
    assert!(from_scissors(&buffer).contains("+change"));
    assert_eq!(from_scissors(&buffer), from_scissors(&reference));
    assert_eq!(sandbox.last_subject(), GENERATED);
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
fn comment_marker_is_the_one_the_installed_git_uses() {
    // From 2.45 Git takes whichever of core.commentChar and core.commentString was set last. Before
    // that it reads only core.commentChar, which its documentation suggests setting as a fallback.
    // Each case: settings in order, then the marker from 2.45 and the marker before it.
    let (character, string) = ("core.commentChar", "core.commentString");
    let cases = [
        ([(character, ";"), (string, "//")], "//", ";"),
        ([(string, "//"), (character, ";")], ";", ";"),
        ([(character, "auto"), (string, "//")], "//", "#"),
        ([(string, "//"), (character, "auto")], "#", "#"),
        ([(character, ";"), (string, "AUTO")], "#", ";"),
    ];
    for (settings, current, before_2_45) in cases {
        let sandbox = Sandbox::new();
        for (key, value) in settings {
            sandbox.set_config(key, value);
        }
        sandbox.install();
        sandbox.stage("a.txt", "change\n");
        let marker = if sandbox.git_reads_comment_string() {
            current
        } else {
            before_2_45
        };

        let buffer = sandbox.assert_committed(&[]);

        assert_message_above_help(&buffer, marker);
    }
}

#[test]
fn auto_after_another_comment_char_fills_message() {
    let sandbox = Sandbox::new();
    fs::write(&sandbox.gitconfig, "[core]\n\tcommentChar = \";\"\n").expect("global Git config");
    sandbox.set_config("core.commentChar", "auto");
    sandbox.install();
    sandbox.stage("a.txt", "change\n");

    let buffer = sandbox.assert_committed(&[]);

    assert_message_above_help(&buffer, "#");
}

/// A reply whose body has an ordinary line, a line starting with `#` and a line starting with `;`.
const MARKER_BODY: &str =
    "Generated subject\n\nKeep the ordinary line\n#include order changed\n; semicolon line\n";

#[test]
fn body_line_starting_with_git_comment_marker_keeps_one_leading_space() {
    let sandbox = Sandbox::new();
    sandbox.install();
    sandbox.stage("a.txt", "change\n");
    sandbox.provider_replies(MARKER_BODY);

    // Only the line that starts with the default marker gets the space; the others are unchanged.
    let printed = printed_message(&sandbox.generate());
    assert_eq!(
        printed,
        "Generated subject\n\nKeep the ordinary line\n #include order changed\n; semicolon line\n"
    );

    let buffer = sandbox.assert_committed(&[]);
    assert!(
        buffer.starts_with(&printed),
        "buffer should open with the text generate printed:\n{buffer}"
    );
    assert_message_above_help(&buffer, "#");
    let message = sandbox.git(&["log", "-1", "--format=%B"]);
    assert_eq!(message.trim_end(), printed.trim_end());
}

#[test]
fn body_line_starting_with_semicolon_comment_char_keeps_one_leading_space() {
    let sandbox = Sandbox::new();
    sandbox.set_config("core.commentChar", ";");
    sandbox.install();
    sandbox.stage("a.txt", "change\n");
    sandbox.provider_replies(MARKER_BODY);

    let printed = printed_message(&sandbox.generate());
    assert_eq!(
        printed,
        "Generated subject\n\nKeep the ordinary line\n#include order changed\n ; semicolon line\n"
    );

    let buffer = sandbox.assert_committed(&[]);
    assert!(
        buffer.starts_with(&printed),
        "buffer should open with the text generate printed:\n{buffer}"
    );
    assert_message_above_help(&buffer, ";");
    let message = sandbox.git(&["log", "-1", "--format=%B"]);
    assert_eq!(message.trim_end(), printed.trim_end());
}

#[test]
fn body_right_after_subject_gets_one_blank_line() {
    // Git reads the first paragraph as the subject, so a body line with no blank line before it
    // would join the subject and push the ticket into the middle of it.
    let sandbox = Sandbox::new();
    sandbox.set_config("diffnib.ticket", "ABC-1");
    sandbox.set_config("diffnib.ticketFormat", "{subject} [{ticket}]");
    sandbox.set_config("diffnib.maxSubjectLength", "40");
    sandbox.install();
    let subject = "Short subject [ABC-1]";
    let cases = [
        (
            "Short subject\nThis body follows directly and is quite long indeed",
            format!("{subject}\n\nThis body follows directly and is quite long indeed\n"),
        ),
        // A first body line that starts with Git's comment marker keeps its one leading space.
        (
            "Short subject\n#include order changed",
            format!("{subject}\n\n #include order changed\n"),
        ),
        // A line holding only a no-break space is text to Git, so it does not count as the blank line.
        (
            "Short subject\n\u{a0}\nThis body follows directly",
            format!("{subject}\n\n\u{a0}\nThis body follows directly\n"),
        ),
    ];
    for (index, (reply, expected)) in cases.iter().enumerate() {
        sandbox.stage(&format!("change-{index}.txt"), "change\n");
        sandbox.provider_replies(reply);
        assert_eq!(printed_message(&sandbox.generate()), *expected, "{reply:?}");

        let buffer = sandbox.assert_committed(&[]);
        assert!(
            buffer.starts_with(expected),
            "{reply:?}: buffer should open with the printed message:\n{buffer}"
        );
        assert_eq!(sandbox.last_subject(), subject, "{reply:?}");
    }
}

#[test]
fn reply_that_already_has_its_blank_line_or_no_body_is_unchanged() {
    let sandbox = Sandbox::new();
    sandbox.stage("a.txt", "change\n");
    // A line of spaces and tabs is blank to Git too, so it counts as the blank line and is kept.
    let replies = [
        "Generated subject\n\nKeep the body",
        "Generated subject\n\n\nKeep the body",
        "Generated subject\n \t\nKeep the body",
        "Generated subject",
    ];
    for reply in replies {
        sandbox.provider_replies(reply);
        assert_eq!(
            printed_message(&sandbox.generate()),
            format!("{reply}\n"),
            "{reply:?}"
        );
    }
}

#[test]
fn sandbox_ignores_git_settings_from_the_environment() {
    // Run one of the tests above in a process whose Git environment points outside its sandbox, at
    // a hook that DiffNib would be free to replace.
    let outside = TempDir::new().expect("temporary directory");
    let hook = outside.path().join("prepare-commit-msg");
    let sentinel = "#!/bin/sh\n# Installed by DiffNib v1\n: sentinel\n";
    fs::write(&hook, sentinel).expect("write sentinel hook");

    let output = Command::new(std::env::current_exe().expect("test binary"))
        .args([
            "--exact",
            "auto_comment_char_fills_message_above_git_help_text",
        ])
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "core.hooksPath")
        .env("GIT_CONFIG_VALUE_0", outside.path())
        .env("GIT_DIR", outside.path())
        .env("GIT_TEMPLATE_DIR", outside.path())
        .output()
        .expect("run the test binary");

    let report = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{report}");
    assert!(report.contains("1 passed"), "{report}");
    assert_eq!(fs::read_to_string(&hook).expect("read hook"), sentinel);
    let entries = fs::read_dir(outside.path()).expect("list directory");
    assert_eq!(entries.count(), 1, "nothing else may be written there");
}

/// The message `diffnib generate` printed; asserts that it succeeded.
fn printed_message(output: &Output) -> String {
    assert!(
        output.status.success(),
        "generate failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout.clone()).expect("generated message is UTF-8")
}

/// Asserts that `diffnib generate` refused the provider's text as containing a ticket reference.
fn assert_ticket_rejected(output: &Output, reply: &str) {
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{reply:?} should be rejected");
    assert!(
        stderr.contains("generated text or ticket format contains a ticket reference"),
        "{reply:?} should be rejected as a ticket reference:\n{stderr}"
    );
}

#[test]
fn preview_summarises_effective_settings_without_disclosing_contents_or_sending() {
    let sandbox = Sandbox::new();
    sandbox.git(&["checkout", "-q", "-b", "fix/PROJ-17"]);
    sandbox.commit_raw_message(b"Private example\n");
    sandbox.set_global_config("diffnib.provider", "codex");
    sandbox.set_config("diffnib.provider", "claude-code");
    sandbox.set_config("diffnib.model", "sonnet");
    sandbox.set_config("diffnib.rules", "Private rule");
    sandbox.set_config("diffnib.style", "plain");
    sandbox.stage("private.txt", "Private change\n");
    let config = sandbox.config_bytes();
    let output = sandbox.command(DIFFNIB).arg("preview").output().unwrap();
    let summary = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(output.status.success(), "{stderr}");
    for expected in [
        "claude-code",
        "sonnet",
        "1 file changed",
        "custom instructions",
        "full",
        "2 recent",
        "plain",
        "PROJ-17",
        "63 characters",
        "--prompt",
    ] {
        assert!(
            summary.contains(expected),
            "missing {expected:?} in {summary}"
        );
    }
    for private in [
        "private.txt",
        "Private change",
        "Private example",
        "Private rule",
    ] {
        assert!(!summary.contains(private) && !stderr.contains(private));
    }
    assert!(!sandbox.provider_started());
    assert!(!sandbox.hook_path().exists());
    assert_eq!(sandbox.config_bytes(), config);
}

#[test]
fn preview_flags_override_saved_settings_without_requiring_credentials() {
    let sandbox = Sandbox::new();
    sandbox.stage("a.txt", "change\n");
    sandbox.set_config("diffnib.provider", "codex");
    sandbox.set_config("diffnib.recentCommits", "0");
    let config = sandbox.config_bytes();
    for model in [None, Some("example-model")] {
        let mut command = sandbox.command(DIFFNIB);
        command.args(["preview", "--provider", "openai"]);
        if let Some(id) = model {
            command.args(["--model", id]);
        }
        let output = command
            .env("OPENAI_API_KEY", "invalid key")
            .output()
            .unwrap();
        let summary = String::from_utf8(output.stdout).unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(summary.contains("openai") && summary.contains("0 recent"));
        assert!(summary.contains(model.unwrap_or("--model")));
        assert!(!summary.contains("invalid key"));
    }
    assert_eq!(sandbox.config_bytes(), config);
}

#[test]
fn preview_prompt_matches_generation_even_when_abbreviated() {
    for limit in ["100000", "600"] {
        let sandbox = Sandbox::new();
        sandbox.set_config("diffnib.maxDiffBytes", limit);
        sandbox.commit_raw_message(b"PROJ-98: Example\n");
        sandbox.stage("file.txt", "staged line\n".repeat(200));
        fs::write(sandbox.repo.join("file.txt"), "unstaged edit\n").unwrap();
        let output = sandbox
            .command(DIFFNIB)
            .args(["preview", "--prompt"])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!sandbox.provider_started());
        let prompt = String::from_utf8(output.stdout).unwrap();
        assert!(prompt.contains("staged line") && !prompt.contains("unstaged edit"));
        assert!(prompt.contains("[ticket]: Example") && !prompt.contains("PROJ-98"));
        printed_message(&sandbox.generate());
        assert_eq!(prompt, sandbox.provider_prompt());
        assert_eq!(
            sandbox.prompt_context()["staged_diff_truncated"],
            limit == "600"
        );
    }
}

#[test]
fn generate_explains_how_to_get_started_without_a_repository_or_staged_changes() {
    let sandbox = Sandbox::new();
    let outside = sandbox.generate_from(&sandbox.home);
    let stderr = String::from_utf8_lossy(&outside.stderr);
    assert!(!outside.status.success());
    assert!(
        stderr.contains("inside a Git") && !stderr.contains("--no-index"),
        "{stderr}"
    );
    let empty = sandbox.generate();
    let stderr = String::from_utf8_lossy(&empty.stderr);
    assert!(!empty.status.success());
    assert!(
        stderr.contains("no staged changes") && stderr.contains("git add"),
        "{stderr}"
    );
    assert!(!sandbox.provider_started());
}

#[test]
fn standard_names_in_generated_text_are_not_tickets() {
    let sandbox = Sandbox::new();
    sandbox.stage("a.txt", "change\n");
    let reply = "Parse UTF-8 and SHA-256 input with ISO-8601 dates";
    sandbox.provider_replies(reply);
    assert_eq!(printed_message(&sandbox.generate()), format!("{reply}\n"));

    // A configured pattern does not stop the built-in names being accepted in the text.
    sandbox.set_config("diffnib.ticketPattern", "PROJ-[0-9]+");
    sandbox.provider_replies("Handle UTF-8 input");
    assert_eq!(printed_message(&sandbox.generate()), "Handle UTF-8 input\n");
}

#[test]
fn standard_name_branch_gets_no_ticket_prefix() {
    let sandbox = Sandbox::new();
    sandbox.git(&["checkout", "-q", "-b", "fix/UTF-8-parsing"]);
    sandbox.stage("a.txt", "change\n");
    sandbox.provider_replies("Parse input");
    assert_eq!(printed_message(&sandbox.generate()), "Parse input\n");

    sandbox.git(&["checkout", "-q", "-b", "fix/ABC-123-UTF-8-parsing"]);
    assert_eq!(
        printed_message(&sandbox.generate()),
        "ABC-123: Parse input\n"
    );
}

#[test]
fn generated_ticket_references_are_still_rejected() {
    let sandbox = Sandbox::new();
    sandbox.stage("a.txt", "change\n");
    // Each reply has a ticket-like match that is not a standard name, in various positions.
    let replies = [
        "Fix ABC-123",
        "Fix #123",
        "Fix SHA-2561",
        "Fix MYUTF-8 parsing",
        "Handle UTF-8 for ABC-123",
        "Handle ABC-123 and UTF-8",
    ];
    for reply in replies {
        sandbox.provider_replies(reply);
        assert_ticket_rejected(&sandbox.generate(), reply);
    }
}

#[test]
fn explicit_ticket_settings_win_over_standard_names() {
    // A pattern the user sets selects a standard name as the ticket, with no exemption.
    let sandbox = Sandbox::new();
    sandbox.git(&["checkout", "-q", "-b", "fix/UTF-8-parsing"]);
    sandbox.set_config("diffnib.ticketPattern", "UTF-[0-9]+");
    sandbox.stage("a.txt", "change\n");
    sandbox.provider_replies("Parse input");
    assert_eq!(printed_message(&sandbox.generate()), "UTF-8: Parse input\n");
    sandbox.provider_replies("Handle UTF-8 input");
    assert_ticket_rejected(&sandbox.generate(), "Handle UTF-8 input");

    // Setting the default pattern explicitly is still the user's choice: no exemption.
    let sandbox = Sandbox::new();
    sandbox.git(&["checkout", "-q", "-b", "fix/UTF-8-parsing"]);
    sandbox.set_config("diffnib.ticketPattern", "[A-Z][A-Z0-9]*-[0-9]+");
    sandbox.stage("a.txt", "change\n");
    sandbox.provider_replies("Parse input");
    assert_eq!(printed_message(&sandbox.generate()), "UTF-8: Parse input\n");

    // diffnib.ticket may name a standard name, which then must not also appear in the text.
    let sandbox = Sandbox::new();
    sandbox.set_config("diffnib.ticket", "UTF-8");
    sandbox.stage("a.txt", "change\n");
    sandbox.provider_replies("Parse input");
    assert_eq!(printed_message(&sandbox.generate()), "UTF-8: Parse input\n");
    sandbox.provider_replies("Handle UTF-8 input");
    assert_ticket_rejected(&sandbox.generate(), "Handle UTF-8 input");

    // The configured pattern's boundaries decide what the selected ticket is in text.
    let sandbox = Sandbox::new();
    sandbox.set_config("diffnib.ticketPattern", r"\bops-[0-9]{2}\b");
    sandbox.set_config("diffnib.ticket", "ops-12");
    sandbox.stage("a.txt", "change\n");
    sandbox.provider_replies("Handle ops-123 timeout");
    assert_eq!(
        printed_message(&sandbox.generate()),
        "ops-12: Handle ops-123 timeout\n"
    );
    sandbox.provider_replies("Handle ops-12 timeout");
    assert_ticket_rejected(&sandbox.generate(), "Handle ops-12 timeout");

    // A selected name is matched as a whole too: SHA-256 is not SHA-25, so it stays exempt.
    let sandbox = Sandbox::new();
    sandbox.set_config("diffnib.ticket", "SHA-25");
    sandbox.stage("a.txt", "change\n");
    sandbox.provider_replies("Use SHA-256");
    assert_eq!(
        printed_message(&sandbox.generate()),
        "SHA-25: Use SHA-256\n"
    );
}

#[test]
fn recent_messages_hide_tickets_but_not_standard_names() {
    let sandbox = Sandbox::new();
    for (file, message) in [
        ("b.txt", "Fix UTF-8 for ABC-123"),
        ("c.txt", "UTF-8: Add decoder"),
        ("d.txt", "Fix SHA-256 parsing"),
    ] {
        sandbox.stage(file, "earlier\n");
        sandbox.git(&["commit", "-q", "-m", message]);
    }
    sandbox.stage("a.txt", "change\n");
    sandbox.provider_replies("Parse input");
    printed_message(&sandbox.generate());

    let prompt = sandbox.provider_prompt();
    assert!(
        prompt.contains("Fix UTF-8 for [ticket]"),
        "recent messages should keep standard names and mask tickets:\n{prompt}"
    );
    assert!(prompt.contains("Fix SHA-256 parsing"), "{prompt}");
    assert!(!prompt.contains("ABC-123"), "{prompt}");

    // A standard name selected as the ticket is masked in history too; other names stay visible.
    sandbox.set_config("diffnib.ticket", "UTF-8");
    printed_message(&sandbox.generate());
    let prompt = sandbox.provider_prompt();
    assert!(
        prompt.contains("[ticket]: Add decoder"),
        "the selected ticket should be masked in recent messages:\n{prompt}"
    );
    assert!(!prompt.contains("UTF-8: Add decoder"), "{prompt}");
    assert!(prompt.contains("Fix [ticket] for [ticket]"), "{prompt}");
    assert!(prompt.contains("Fix SHA-256 parsing"), "{prompt}");
}

#[test]
fn recent_message_in_a_legacy_log_encoding_keeps_its_accented_letter() {
    let sandbox = Sandbox::new();
    // The message is stored as UTF-8; only the log output encoding is Latin-1.
    sandbox.set_config("i18n.logOutputEncoding", "ISO-8859-1");
    sandbox.stage("a.txt", "notes\n");
    sandbox.git(&["commit", "-q", "-m", "Caf\u{e9} notes"]);
    sandbox.stage("b.txt", "change\n");
    sandbox.provider_replies("Add notes");
    assert_eq!(printed_message(&sandbox.generate()), "Add notes\n");

    let context = sandbox.prompt_context();
    let recent = context["recent_commit_messages"]
        .as_array()
        .expect("recent commit messages");
    assert_eq!(
        recent[0], "Caf\u{e9} notes",
        "the recent message should arrive exactly, with its accented letter:\n{context}"
    );
}

#[test]
fn undecodable_recent_message_is_replaced_and_the_others_are_kept() {
    let sandbox = Sandbox::new();
    sandbox.stage("first.txt", "first\n");
    sandbox.git(&["commit", "-q", "-m", "First change"]);
    // Latin-1 bytes that are not valid UTF-8, with no encoding header, between two ordinary commits.
    sandbox.commit_raw_message(b"Caf\xe9 middle\n");
    sandbox.stage("third.txt", "third\n");
    sandbox.git(&["commit", "-q", "-m", "Third change"]);
    sandbox.stage("a.txt", "change\n");
    sandbox.provider_replies("Parse input");
    assert_eq!(printed_message(&sandbox.generate()), "Parse input\n");

    let context = sandbox.prompt_context();
    let recent: Vec<&str> = context["recent_commit_messages"]
        .as_array()
        .expect("recent commit messages")
        .iter()
        .map(|message| message.as_str().expect("a message string"))
        .collect();
    assert_eq!(
        recent,
        ["Third change", "Caf\u{FFFD} middle", "First change", "Base"],
        "every recent message should be kept, in order, with the bad byte replaced:\n{context}"
    );
}

#[test]
fn undecodable_bytes_are_replaced_in_the_prompt_and_nothing_is_written() {
    let sandbox = Sandbox::new();
    // A Latin-1 file, which Git treats as text, beside a UTF-8 file with accented letters.
    let latin1: &[u8] = b"caf\xe9 au lait\n";
    sandbox.stage("latin1.txt", latin1);
    sandbox.stage("utf8.txt", "caf\u{e9} cr\u{e8}me\n");
    let index = sandbox.git(&["ls-files", "--stage"]);
    sandbox.provider_replies("Add cafe notes");
    assert_eq!(printed_message(&sandbox.generate()), "Add cafe notes\n");

    let context = sandbox.prompt_context();
    let diff = context["staged_diff"]
        .as_str()
        .expect("the staged diff text");
    assert!(
        diff.contains("+caf\u{e9} cr\u{e8}me\n"),
        "UTF-8 patch lines should stay intact:\n{diff}"
    );
    assert!(
        diff.contains("+caf\u{FFFD} au lait\n"),
        "the undecodable byte should become U+FFFD:\n{diff}"
    );
    assert_eq!(context["staged_diff_truncated"], false);

    // Nothing DiffNib reads is written: the index (with the staged blob) and the file stay as they were.
    assert_eq!(sandbox.git(&["ls-files", "--stage"]), index);
    assert_eq!(fs::read(sandbox.repo.join("latin1.txt")).unwrap(), latin1);
}

#[test]
fn undecodable_diff_over_the_budget_is_abbreviated_within_the_limit() {
    let sandbox = Sandbox::new();
    const LIMIT: usize = 2000;
    sandbox.set_config("diffnib.maxDiffBytes", &LIMIT.to_string());
    // Each "x" and undecodable byte is 2 bytes in the patch, but U+FFFD takes 3 bytes in place of
    // the byte. The raw diff fits the budget; the text sent after replacement does not.
    let mut latin1 = b"x\xe9".repeat(10);
    latin1.push(b'\n');
    let latin1 = latin1.repeat(60);
    sandbox.stage("latin1.txt", &latin1);
    sandbox.stage("utf8.txt", "caf\u{e9}\n");
    sandbox.provider_replies("Add notes");
    assert_eq!(printed_message(&sandbox.generate()), "Add notes\n");

    let context = sandbox.prompt_context();
    let diff = context["staged_diff"]
        .as_str()
        .expect("the staged diff text");
    assert_eq!(context["staged_diff_truncated"], true);
    assert!(
        diff.len() <= LIMIT,
        "the decoded diff is {} bytes, over the {LIMIT}-byte budget:\n{diff}",
        diff.len()
    );
    assert!(diff.contains("Changed files"), "{diff}");
    // The patch excerpts must be there too, not only the summary: a complete Latin-1 added line
    // with U+FFFD in place of each byte, and the UTF-8 file's added line intact.
    let latin1_line = format!("+{}\n", "x\u{FFFD}".repeat(10));
    assert!(
        diff.contains(&latin1_line),
        "a complete Latin-1 added line should be kept:\n{diff}"
    );
    assert!(
        diff.contains("+caf\u{e9}\n"),
        "the UTF-8 added line should be intact:\n{diff}"
    );
}

#[test]
fn diff_relative_still_sends_the_whole_staged_change_from_a_subdirectory() {
    let sandbox = Sandbox::new();
    sandbox.set_config("diff.relative", "true");
    let sub = sandbox.repo.join("sub");
    fs::create_dir_all(&sub).expect("create subdirectory");

    // Only the top-level file is staged: generating from sub must not say there are no changes.
    sandbox.stage("top.txt", "top line\n");
    sandbox.provider_replies("Add top file");
    assert_eq!(
        printed_message(&sandbox.generate_from(&sub)),
        "Add top file\n"
    );
    let context = sandbox.prompt_context();
    let diff = context["staged_diff"]
        .as_str()
        .expect("the staged diff text");
    assert!(diff.contains("+top line\n"), "{diff}");

    // Both files are staged: the provider gets both patches, with full paths.
    sandbox.stage("sub/inner.txt", "inner line\n");
    sandbox.provider_replies("Add both files");
    assert_eq!(
        printed_message(&sandbox.generate_from(&sub)),
        "Add both files\n"
    );
    let context = sandbox.prompt_context();
    let diff = context["staged_diff"]
        .as_str()
        .expect("the staged diff text");
    assert_eq!(context["staged_diff_truncated"], false);
    assert!(diff.contains("diff --git a/top.txt b/top.txt\n"), "{diff}");
    assert!(diff.contains("+top line\n"), "{diff}");
    assert!(
        diff.contains("diff --git a/sub/inner.txt b/sub/inner.txt\n"),
        "{diff}"
    );
    assert!(diff.contains("+inner line\n"), "{diff}");
}

#[test]
fn diff_relative_over_the_budget_lists_every_staged_file_by_full_path() {
    let sandbox = Sandbox::new();
    sandbox.set_config("diff.relative", "true");
    const LIMIT: usize = 2000;
    sandbox.set_config("diffnib.maxDiffBytes", &LIMIT.to_string());
    let sub = sandbox.repo.join("sub");
    fs::create_dir_all(&sub).expect("create subdirectory");
    sandbox.stage("top.txt", "top line\n".repeat(200));
    sandbox.stage("sub/inner.txt", "inner line\n".repeat(200));
    sandbox.provider_replies("Add both files");
    assert_eq!(
        printed_message(&sandbox.generate_from(&sub)),
        "Add both files\n"
    );

    let context = sandbox.prompt_context();
    assert_eq!(context["staged_diff_truncated"], true);
    let diff = context["staged_diff"]
        .as_str()
        .expect("the staged diff text");
    assert!(
        diff.len() <= LIMIT,
        "the decoded diff is {} bytes, over the {LIMIT}-byte budget:\n{diff}",
        diff.len()
    );
    let (summary, excerpts) = diff
        .split_once("Patch excerpts")
        .expect("a file summary, then patch excerpts");
    assert!(
        summary.contains("top.txt") && summary.contains("sub/inner.txt"),
        "the summary should list both files by full path:\n{diff}"
    );
    assert!(
        excerpts.contains("+top line\n"),
        "the top-level file's patch should be in the excerpts:\n{diff}"
    );
}

/// Adds `a-sub`, a submodule of this repository, commits it, then stages a new commit inside it.
/// Returns that new commit's id. Nothing else is staged.
fn stage_submodule_update(sandbox: &Sandbox) -> String {
    // The repository serves as its own submodule; Git needs leave to clone from a local path.
    let source = sandbox.repo.to_str().expect("UTF-8 path");
    let allow = "protocol.file.allow=always";
    sandbox.git(&["-c", allow, "submodule", "--quiet", "add", source, "a-sub"]);
    sandbox.git(&["commit", "-q", "-m", "Add submodule"]);
    let (name, email) = ("user.name=DiffNib Test", "user.email=test@example.invalid");
    let next = ["commit", "-q", "--allow-empty", "-m", "Next"];
    sandbox.git(&[&["-C", "a-sub", "-c", name, "-c", email], &next[..]].concat());
    let new_commit = sandbox.git(&["-C", "a-sub", "rev-parse", "HEAD"]);
    sandbox.git(&["add", "a-sub"]);
    new_commit.trim_end().to_owned()
}

/// Makes `git diff` hide submodule changes through the repository's configuration.
fn ignore_in_config(sandbox: &Sandbox) {
    sandbox.set_config("diff.ignoreSubmodules", "all");
}

/// Makes `git diff` hide `a-sub` through `ignore = all` in the staged .gitmodules.
fn ignore_in_gitmodules(sandbox: &Sandbox) {
    sandbox.git(&[
        "config",
        "-f",
        ".gitmodules",
        "submodule.a-sub.ignore",
        "all",
    ]);
    sandbox.git(&["add", ".gitmodules"]);
}

#[test]
fn staged_submodule_update_is_sent_when_git_ignores_submodule_diffs() {
    let sandbox = Sandbox::new();
    let new_commit = stage_submodule_update(&sandbox);
    ignore_in_config(&sandbox);

    sandbox.provider_replies("Update submodule");
    assert_eq!(printed_message(&sandbox.generate()), "Update submodule\n");
    let context = sandbox.prompt_context();
    let diff = context["staged_diff"]
        .as_str()
        .expect("the staged diff text");
    assert!(diff.contains("diff --git a/a-sub b/a-sub\n"), "{diff}");
    assert!(
        diff.contains(&format!("+Subproject commit {new_commit}\n")),
        "{diff}"
    );
}

#[test]
fn staged_submodule_update_is_sent_with_a_file_when_gitmodules_ignores_it() {
    let sandbox = Sandbox::new();
    let new_commit = stage_submodule_update(&sandbox);
    ignore_in_gitmodules(&sandbox);
    sandbox.stage("b.txt", "added line\n");

    sandbox.provider_replies("Update submodule and add file");
    assert_eq!(
        printed_message(&sandbox.generate()),
        "Update submodule and add file\n"
    );
    let context = sandbox.prompt_context();
    let diff = context["staged_diff"]
        .as_str()
        .expect("the staged diff text");
    assert!(
        diff.contains(&format!("+Subproject commit {new_commit}\n")),
        "{diff}"
    );
    assert!(diff.contains("+added line\n"), "{diff}");
}

#[test]
fn submodule_update_is_listed_in_the_summary_when_git_ignores_it_and_the_diff_is_abbreviated() {
    type Setup = fn(&Sandbox);
    const LIMIT: usize = 2000;
    let cases: [(&str, Setup); 2] = [
        ("diff.ignoreSubmodules", ignore_in_config),
        ("ignore = all in .gitmodules", ignore_in_gitmodules),
    ];
    for (setting, ignore) in cases {
        let sandbox = Sandbox::new();
        sandbox.set_config("diffnib.maxDiffBytes", &LIMIT.to_string());
        stage_submodule_update(&sandbox);
        ignore(&sandbox);
        sandbox.stage("top.txt", "top line\n".repeat(200));

        sandbox.provider_replies("Update submodule and add file");
        assert_eq!(
            printed_message(&sandbox.generate()),
            "Update submodule and add file\n",
            "{setting}"
        );
        let context = sandbox.prompt_context();
        assert_eq!(context["staged_diff_truncated"], true, "{setting}");
        let diff = context["staged_diff"]
            .as_str()
            .expect("the staged diff text");
        assert!(
            diff.len() <= LIMIT,
            "{setting}: the decoded diff is {} bytes, over the {LIMIT}-byte budget:\n{diff}",
            diff.len()
        );
        let (summary, _) = diff
            .split_once("Patch excerpts")
            .expect("a file summary, then patch excerpts");
        assert!(
            summary.contains("a-sub"),
            "{setting}: the summary should name the submodule:\n{diff}"
        );
    }
}

#[test]
fn undecodable_staged_file_still_gets_a_generated_subject_on_commit() {
    let sandbox = Sandbox::new();
    sandbox.install();
    sandbox.stage("latin1.txt", b"caf\xe9 au lait\n");

    let buffer = sandbox.assert_committed(&[]);

    assert_message_above_help(&buffer, "#");
    assert!(sandbox.provider_started());
    assert_eq!(sandbox.last_subject(), GENERATED);
}

/// The bytes of Git's verbose footer: from its scissors line to the end of the buffer.
fn footer_bytes(buffer: &[u8]) -> &[u8] {
    let at = buffer
        .windows(SCISSORS.len())
        .position(|window| window == SCISSORS.as_bytes())
        .expect("buffer has a scissors line");
    let line = buffer[..at].iter().rposition(|byte| *byte == b'\n');
    &buffer[line.map_or(0, |i| i + 1)..]
}

#[test]
fn verbose_commit_with_undecodable_staged_file_keeps_git_footer_bytes() {
    // Git's verbose buffer has its footer after an empty line in both layouts. With "d" as the
    // marker, the diff's own "diff --git" header starts with the marker too.
    let cases: [(&str, &[&str]); 4] = [
        ("#", &["-v"]),
        ("#", &["-v", "--cleanup=scissors"]),
        ("d", &["-v"]),
        ("d", &["-v", "--cleanup=scissors"]),
    ];
    for (marker, args) in cases {
        let sandbox = Sandbox::new();
        sandbox.set_config("core.commentChar", marker);
        sandbox.install();
        sandbox.stage("latin1.txt", b"caf\xe9 au lait\n");
        // Git's own buffer, written without the hook, is the reference for the footer.
        let reference = sandbox.commit(args, false).raw;
        let footer = footer_bytes(&reference);
        assert!(
            footer.contains(&0xe9),
            "{marker} {args:?}: the footer should hold the raw staged byte"
        );

        let commit = sandbox.commit(args, true);

        assert!(
            commit.output.status.success(),
            "{marker} {args:?} commit failed: {}",
            String::from_utf8_lossy(&commit.output.stderr)
        );
        assert!(sandbox.provider_started(), "{marker} {args:?}");
        assert_eq!(sandbox.last_subject(), GENERATED, "{marker} {args:?}");
        // The generated message comes first, then Git's buffer exactly as Git wrote it.
        assert_eq!(
            commit.raw,
            [format!("{GENERATED}\n\n").as_bytes(), &reference].concat(),
            "{marker} {args:?}"
        );
    }
}

#[test]
fn undecodable_text_from_a_chained_hook_is_kept_and_provider_not_started() {
    // Each case: the cleanup mode, commit arguments, and what the chained hook writes above Git's
    // buffer. Git commits the Latin-1 subject in each, so DiffNib must not take it for a comment
    // or for part of Git's footer, which has a comment line directly after its scissors line.
    let subject: &[u8] = b"Caf\xe9 : subject from chained hook\n";
    let cases: [(&str, &[&str], String); 3] = [
        ("whitespace", &["-v"], "\n# ".to_owned()),
        ("whitespace", &[], "\n# ".to_owned()),
        ("strip", &[], format!("\n# {SCISSORS}\n")),
    ];
    for (cleanup, commit_args, above) in cases {
        let name = format!("{cleanup} {commit_args:?} {above:?}");
        let text = [above.as_bytes(), subject].concat();
        let sandbox = Sandbox::new();
        sandbox.set_config("commit.cleanup", cleanup);
        sandbox.set_config("i18n.commitEncoding", "ISO-8859-1");
        sandbox.stage("latin1.txt", b"caf\xe9 au lait\n");
        sandbox.chain_after(&text);

        let commit = sandbox.commit(commit_args, true);

        assert!(
            commit.output.status.success(),
            "{name}: commit failed: {}",
            String::from_utf8_lossy(&commit.output.stderr)
        );
        assert!(!sandbox.provider_started(), "{name}: provider ran");
        let before = fs::read(sandbox.path("before-diffnib")).expect("read copy");
        assert!(before.starts_with(&text), "{name}");
        assert_eq!(commit.raw, before, "{name}: user text must not be changed");
        let message = sandbox.git(&["log", "-1", "--encoding=UTF-8", "--format=%B"]);
        assert!(
            message.contains("Caf\u{e9} : subject from chained hook\n"),
            "{name}: {message}"
        );
        assert!(!message.contains(GENERATED), "{name}: {message}");
    }
}

/// Stages a change whose diff is well over the 64 KiB pipe buffer, so a prompt written to a CLI
/// that has already exited cannot fit in the pipe.
fn stage_change_larger_than_pipe_buffer(sandbox: &Sandbox) {
    sandbox.set_config("diffnib.maxDiffBytes", "1000000");
    let lines: String = (0..60_000).map(|i| format!("{i:06}\n")).collect();
    sandbox.stage("large.txt", lines);
    assert!(sandbox.git(&["diff", "--cached"]).len() > 256 * 1024);
}

#[test]
fn provider_that_exits_early_is_reported_as_failed_not_as_broken_pipe() {
    let sandbox = Sandbox::new();
    stage_change_larger_than_pipe_buffer(&sandbox);
    // Exits at once without reading its prompt, and writes to stderr, which DiffNib must hide.
    sandbox.replace_provider("printf 'secret-prompt-text' >&2\nexit 1\n");

    let output = sandbox.generate();

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "generate should fail:\n{stderr}");
    assert!(
        sandbox.provider_started(),
        "the stand-in provider should have run"
    );
    assert!(
        stderr.contains("claude-code exited with exit status: 1"),
        "the failed CLI should be named with its exit status:\n{stderr}"
    );
    assert!(
        stderr.contains("run the CLI directly"),
        "the advice to run the CLI directly should be given:\n{stderr}"
    );
    assert!(!stderr.contains("Broken pipe"), "{stderr}");
    assert!(!stderr.contains("secret-prompt-text"), "{stderr}");
    assert!(output.stdout.is_empty(), "no message should be printed");
}

#[test]
fn provider_that_exits_successfully_without_reading_the_prompt_fails() {
    let sandbox = Sandbox::new();
    stage_change_larger_than_pipe_buffer(&sandbox);
    // Prints a valid reply and exits 0 without reading its prompt; the reply must not be used.
    sandbox.replace_provider(&format!("printf '%s' '{PROVIDER_JSON}'\n"));

    let output = sandbox.generate();

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "generate should fail:\n{stderr}");
    assert!(
        sandbox.provider_started(),
        "the stand-in provider should have run"
    );
    assert!(
        stderr.contains("claude-code did not read the whole prompt"),
        "the error should name the provider and the unread prompt:\n{stderr}"
    );
    assert!(output.stdout.is_empty(), "no message should be printed");
}

/// The machine's program called `name`, found on the inherited PATH. It is used only to link the
/// program into a sandbox's tools directory. The path is absolute even for a relative PATH entry,
/// because a link to it is read from another directory.
fn real_tool(name: &str) -> PathBuf {
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .map(|directory| std::path::absolute(directory.join(name)).expect("absolute path"))
        .find(|candidate| {
            candidate
                .metadata()
                .is_ok_and(|file| file.is_file() && file.permissions().mode() & 0o111 != 0)
        })
        .unwrap_or_else(|| panic!("{name} is on the PATH the sandbox links its tools from"))
}

#[test]
fn missing_provider_cli_is_reported_with_install_advice() {
    let sandbox = Sandbox::new();
    sandbox.stage("new.txt", "new\n");
    // PATH is the tools directory alone, so the stand-in in bin is not found, nor is any claude.
    let output = sandbox
        .command_with_path(DIFFNIB, sandbox.tools.as_os_str())
        .arg("generate")
        .output()
        .expect("run diffnib generate");

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "generate should fail:\n{stderr}");
    assert!(
        stderr.contains("cannot start claude-code; install and authenticate its CLI first"),
        "the missing CLI should be named with the install advice:\n{stderr}"
    );
    assert!(output.stdout.is_empty(), "no message should be printed");
}

/// The text an install prints, on the line for a warning, when a provider has no model.
const MODEL_WARNING: &str = "git config --local diffnib.model MODEL";

#[test]
fn blank_install_model_is_refused_before_anything_changes() {
    for model in ["", "   ", " \t "] {
        let sandbox = Sandbox::new();
        sandbox.set_config("diffnib.model", "valid-model");
        let config = sandbox.config_bytes();
        let output = sandbox.run_install(&["--provider", "anthropic", "--model", model]);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success(),
            "install with model {model:?} should fail:\n{stderr}"
        );
        assert!(
            stderr.contains("model cannot be empty"),
            "install with model {model:?} should say the model cannot be empty:\n{stderr}"
        );
        assert!(
            !sandbox.hook_path().exists(),
            "no hook should be created for model {model:?}"
        );
        assert!(
            !sandbox.repo.join(".git/hooks").exists(),
            "no hooks directory should be created for model {model:?}"
        );
        assert_eq!(
            sandbox.config_bytes(),
            config,
            "Git configuration should be unchanged for model {model:?}"
        );

        // With DiffNib's hook already installed, a refused install leaves it and the configuration alone.
        sandbox.install();
        let hook = fs::read(sandbox.hook_path()).expect("read installed hook");
        let config = sandbox.config_bytes();
        let output = sandbox.run_install(&["--provider", "anthropic", "--model", model]);
        assert!(
            !output.status.success(),
            "install with model {model:?} should fail over an existing hook"
        );
        assert_eq!(
            fs::read(sandbox.hook_path()).expect("read installed hook"),
            hook,
            "the installed hook should be unchanged for model {model:?}"
        );
        assert_eq!(
            sandbox.config_bytes(),
            config,
            "Git configuration should be unchanged over an existing hook for model {model:?}"
        );
    }
}

/// Settings applied before an install in one of the warning cases.
struct WarningCase {
    name: &'static str,
    args: &'static [&'static str],
    setup: fn(&Sandbox),
    /// The provider the warning must name.
    provider: &'static str,
}

#[test]
fn api_provider_without_model_installs_and_warns() {
    let cases = [
        WarningCase {
            name: "anthropic with no model",
            args: &["--provider", "anthropic"],
            setup: |_| {},
            provider: "anthropic",
        },
        WarningCase {
            name: "openai with no model",
            args: &["--provider", "openai"],
            setup: |_| {},
            provider: "openai",
        },
        WarningCase {
            name: "global anthropic provider, no flags",
            args: &[],
            setup: |sandbox| sandbox.set_global_config("diffnib.provider", "anthropic"),
            provider: "anthropic",
        },
        WarningCase {
            name: "anthropic with a blank local model",
            args: &["--provider", "anthropic"],
            setup: |sandbox| sandbox.set_config("diffnib.model", "  "),
            provider: "anthropic",
        },
    ];
    for case in cases {
        let sandbox = Sandbox::new();
        (case.setup)(&sandbox);
        let output = sandbox.run_install(case.args);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "{}: install should succeed:\n{stderr}",
            case.name
        );
        assert!(
            fs::read_to_string(sandbox.hook_path())
                .is_ok_and(|hook| hook.contains("# Installed by DiffNib v1")),
            "{}: the DiffNib hook should be installed",
            case.name
        );
        assert!(
            stderr.lines().any(|line| line.starts_with("diffnib: ")
                && line.contains(case.provider)
                && line.contains(MODEL_WARNING)),
            "{}: install should warn that {} needs a model and how to set one:\n{stderr}",
            case.name,
            case.provider
        );
    }
}

#[test]
fn install_without_api_model_need_does_not_warn() {
    let cases = [
        WarningCase {
            name: "anthropic with --model",
            args: &["--provider", "anthropic", "--model", "claude-example"],
            setup: |_| {},
            provider: "anthropic",
        },
        WarningCase {
            name: "anthropic with a global model",
            args: &["--provider", "anthropic"],
            setup: |sandbox| sandbox.set_global_config("diffnib.model", "claude-example"),
            provider: "anthropic",
        },
        WarningCase {
            name: "anthropic with a local model already set",
            args: &["--provider", "anthropic"],
            setup: |sandbox| sandbox.set_config("diffnib.model", "claude-example"),
            provider: "anthropic",
        },
        WarningCase {
            name: "claude-code with no model",
            args: &["--provider", "claude-code"],
            setup: |_| {},
            provider: "claude-code",
        },
        WarningCase {
            name: "codex with no model",
            args: &["--provider", "codex"],
            setup: |_| {},
            provider: "codex",
        },
        WarningCase {
            name: "cursor with no model",
            args: &["--provider", "cursor"],
            setup: |_| {},
            provider: "cursor",
        },
        WarningCase {
            name: "no flags and no provider configured",
            args: &[],
            setup: |_| {},
            provider: "claude-code",
        },
        WarningCase {
            name: "an unknown configured provider",
            args: &[],
            setup: |sandbox| sandbox.set_config("diffnib.provider", "unknown"),
            provider: "unknown",
        },
    ];
    for case in cases {
        let sandbox = Sandbox::new();
        (case.setup)(&sandbox);
        let output = sandbox.run_install(case.args);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "{}: install should succeed:\n{stderr}",
            case.name
        );
        assert!(
            sandbox.hook_path().exists(),
            "{}: the DiffNib hook should be installed",
            case.name
        );
        assert!(
            !stderr.contains(MODEL_WARNING),
            "{}: install should not warn about a model:\n{stderr}",
            case.name
        );
    }
}

/// Runs diffnib with a stderr that rejects every write: the pipe's reader is gone before diffnib
/// starts, so the result does not depend on timing. A closed descriptor would not do, because Rust
/// reopens closed standard descriptors on /dev/null.
fn run_with_broken_stderr(sandbox: &Sandbox, args: &[&str]) -> Output {
    let (reader, writer) = std::io::pipe().expect("create pipe");
    drop(reader);
    sandbox
        .command(DIFFNIB)
        .args(args)
        .stderr(Stdio::from(writer))
        .output()
        .expect("run diffnib")
}

#[test]
fn broken_stderr_does_not_fail_install() {
    let sandbox = Sandbox::new();
    // An API provider with no model, so install writes both its installed line and the warning.
    let output = run_with_broken_stderr(&sandbox, &["install", "--provider", "anthropic"]);
    assert!(
        output.status.success(),
        "install should exit 0 when its messages cannot be written, got {}",
        output.status
    );
    assert!(
        sandbox.hook_path().exists(),
        "the hook should be installed even though its messages cannot be written"
    );
}

#[test]
fn broken_stderr_does_not_fail_uninstall() {
    let sandbox = Sandbox::new();
    sandbox.install();
    let output = run_with_broken_stderr(&sandbox, &["uninstall"]);
    assert!(
        output.status.success(),
        "uninstall should exit 0 when its message cannot be written, got {}",
        output.status
    );
    assert!(
        !sandbox.hook_path().exists(),
        "the hook should be removed even though the message cannot be written"
    );
}

/// Puts a stand-in Git ahead of the real one in the sandbox's bin directory. Its answer to
/// `rev-parse --path-format=absolute --git-path NAME` is what Git before 2.31 gives: the option
/// echoed on a line of its own, then the path relative to the current directory, with exit 0.
/// Every other call goes to the real Git.
fn offer_git_before_2_31(sandbox: &Sandbox) {
    let git = real_tool("git").display().to_string();
    write_script(
        &sandbox.bin.join("git"),
        &format!(
            "if [ \"$1 $2\" = 'rev-parse --path-format=absolute' ]; then\n  printf '%s\\n' '--path-format=absolute'\n  exec '{git}' rev-parse --git-path \"$4\"\nfi\nexec '{git}' \"$@\"\n"
        ),
    );
}

fn top_level_entries(sandbox: &Sandbox) -> Vec<std::ffi::OsString> {
    let mut names: Vec<_> = fs::read_dir(&sandbox.repo)
        .expect("read repository")
        .map(|entry| entry.expect("directory entry").file_name())
        .collect();
    names.sort();
    names
}

#[test]
fn install_refuses_git_that_echoes_path_format_absolute() {
    let sandbox = Sandbox::new();
    offer_git_before_2_31(&sandbox);
    let entries = top_level_entries(&sandbox);
    let config = sandbox.config_bytes();

    let output = sandbox
        .command(DIFFNIB)
        .args(["install", "--provider", "claude-code"])
        .output()
        .expect("run diffnib install");

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "install should fail:\n{stderr}");
    assert!(
        stderr.contains("Git 2.31"),
        "the error should name Git 2.31 as the minimum:\n{stderr}"
    );
    assert_eq!(
        top_level_entries(&sandbox),
        entries,
        "a refused install should create nothing in the repository"
    );
    assert_eq!(
        sandbox.config_bytes(),
        config,
        "a refused install should not change .git/config"
    );
    assert!(!sandbox.hook_path().exists(), "no hook should be installed");
}

#[test]
fn uninstall_refuses_git_that_echoes_path_format_absolute() {
    let sandbox = Sandbox::new();
    sandbox.install();
    let hook = fs::read(sandbox.hook_path()).expect("read installed hook");
    let entries = top_level_entries(&sandbox);
    offer_git_before_2_31(&sandbox);

    let output = sandbox
        .command(DIFFNIB)
        .arg("uninstall")
        .output()
        .expect("run diffnib uninstall");

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "uninstall should fail:\n{stderr}");
    assert!(
        stderr.contains("Git 2.31"),
        "the error should name Git 2.31 as the minimum:\n{stderr}"
    );
    assert_eq!(
        fs::read(sandbox.hook_path()).expect("the hook should still exist"),
        hook,
        "a refused uninstall should leave the hook's bytes unchanged"
    );
    assert_eq!(
        top_level_entries(&sandbox),
        entries,
        "a refused uninstall should change nothing in the repository"
    );
}

/// Runs `diffnib setup` with `args`, typing `answers`. Its PATH is the sandbox's, so a diffnib
/// installed on this computer cannot be found.
fn setup(sandbox: &Sandbox, args: &[&str], answers: &str) -> Output {
    let mut child = sandbox
        .command(DIFFNIB)
        .arg("setup")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run diffnib setup");
    // Setup may refuse before it reads an answer; its exit status is what the test checks.
    let _ = child
        .stdin
        .take()
        .expect("setup stdin")
        .write_all(answers.as_bytes());
    child.wait_with_output().expect("wait for diffnib setup")
}

fn assert_ok(output: &Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(output.status.success(), "should succeed:\n{stderr}");
    stderr
}

const REPO: &[&str] = &["--repo", "--yes", "--provider", "claude-code"];
const GLOBAL: &[&str] = &["--global", "--yes", "--provider", "claude-code"];

fn uninstall(sandbox: &Sandbox, args: &[&str]) -> String {
    assert_ok(
        &sandbox
            .command(DIFFNIB)
            .arg("uninstall")
            .args(args)
            .output()
            .expect("run diffnib uninstall"),
    )
}

/// Puts a stand-in Git in the sandbox's bin directory, ahead of the linked Git, that calls itself
/// 2.50, which has no hooks in configuration.
fn offer_git_before_2_54(sandbox: &Sandbox) {
    write_script(
        &sandbox.bin.join("git"),
        &format!(
            "if [ \"$1\" = version ]; then echo 'git version 2.50.1'; exit 0; fi\nexec '{}' \"$@\"\n",
            real_tool("git").display()
        ),
    );
}

fn has_config_hooks(sandbox: &Sandbox) -> bool {
    let text = sandbox.git(&["version"]);
    let mut parts = text.split_whitespace().nth(2).unwrap().split('.');
    let mut number = || parts.next().unwrap().parse::<u32>().unwrap();
    (number(), number()) >= (2, 54)
}

/// A hook of the user's own that leaves a trace, so a test can tell that it still runs.
fn own_hook(sandbox: &Sandbox, path: &Path) -> String {
    fs::create_dir_all(path.parent().expect("hook directory")).expect("create hook directory");
    write_script(
        path,
        &format!("echo ran >> '{}'\n", trace(sandbox).display()),
    );
    fs::read_to_string(path).expect("read own hook")
}

fn trace(sandbox: &Sandbox) -> PathBuf {
    sandbox.path("own-hook-ran")
}

fn times_own_hook_ran(sandbox: &Sandbox) -> usize {
    fs::read_to_string(trace(sandbox)).map_or(0, |text| text.lines().count())
}

/// Stages a file, commits without a message and asserts that DiffNib wrote the subject.
fn assert_generates(sandbox: &Sandbox, file: &str) {
    sandbox.stage(file, "new\n");
    sandbox.assert_committed(&[]);
    assert_eq!(sandbox.last_subject(), GENERATED);
}

#[test]
fn guided_model_picker_saves_the_selected_id_for_each_cli() {
    for (provider, program, response, expected) in [
        (
            "codex",
            "codex",
            r#"{"models":[{"slug":"internal","visibility":"hide"},{"slug":"gpt-example","display_name":"Example","visibility":"list"}]}"#,
            "gpt-example",
        ),
        (
            "claude-code",
            "claude",
            r#"{"type":"control_response","response":{"request_id":"diffnib","subtype":"success","response":{"models":[{"value":"default"},{"value":"sonnet","displayName":"Sonnet","resolvedModel":"claude-sonnet-example"}]}}}"#,
            "sonnet",
        ),
        (
            "grok-build",
            "grok",
            "You are logged in.\nDefault model: default\n\nAvailable models:\n  * default (default)\n  - composer-example[fast=false]",
            "composer-example[fast=false]",
        ),
    ] {
        let sandbox = Sandbox::new();
        let input = sandbox.path("catalogue-input");
        write_script(
            &sandbox.bin.join(program),
            &format!(
                "cat > '{}'\ncat <<'CATALOGUE'\n{response}\nCATALOGUE\n",
                input.display()
            ),
        );
        sandbox.stage("private.txt", "never send staged text");
        let args = ["--repo", "--via", "file", "--provider", provider];
        let stderr = assert_ok(&setup(&sandbox, &args, "99\n1\ny\n"));
        assert_eq!(
            sandbox.git(&["config", "--local", "diffnib.model"]).trim(),
            expected,
            "{stderr}"
        );
        assert!(
            stderr.contains(expected) && !stderr.contains("internal"),
            "{stderr}"
        );
        let input = fs::read_to_string(input).unwrap();
        if program == "claude" {
            let control: serde_json::Value = serde_json::from_str(&input).unwrap();
            assert_eq!(control["request"]["subtype"], "initialize");
            assert!(!input.contains("never send staged text"));
        } else {
            assert!(input.is_empty());
        }
    }
}

#[test]
fn model_picker_keeps_numbering_across_pages_and_uses_the_selected_page() {
    let sandbox = Sandbox::new();
    let lines = (1..=14)
        .map(|n| format!("  - model-{n}"))
        .collect::<Vec<_>>()
        .join("\n");
    write_script(
        &sandbox.bin.join("grok"),
        &format!("cat <<'END'\nAvailable models:\n{lines}\nEND\n"),
    );
    let stderr = assert_ok(&setup(
        &sandbox,
        &["--repo", "--via", "file", "--provider", "grok-build"],
        "n\np\nn\n14\ny\n",
    ));
    assert!(stderr.contains("14. model-14"), "{stderr}");
    assert_eq!(
        sandbox.git(&["config", "--local", "diffnib.model"]).trim(),
        "model-14"
    );
}

#[test]
fn model_lookup_failure_allows_manual_entry_without_printing_provider_output() {
    let sandbox = Sandbox::new();
    write_script(
        &sandbox.bin.join("grok"),
        "echo private-output\necho private-error >&2\nexit 1\n",
    );
    let stderr = assert_ok(&setup(
        &sandbox,
        &["--global", "--provider", "grok-build"],
        "1\nmanual-model\ny\n",
    ));
    assert!(
        stderr.contains("Could not list models") && !stderr.contains("private-"),
        "{stderr}"
    );
    assert_eq!(
        sandbox.git(&["config", "--global", "diffnib.model"]).trim(),
        "manual-model"
    );
}

#[test]
fn setup_remembers_each_provider_and_can_return_to_its_default() {
    let sandbox = Sandbox::new();
    let cli = ["--repo", "--via", "file", "--provider", "claude-code"];
    assert_ok(&setup(
        &sandbox,
        &[&cli[..], &["--model", "haiku", "--yes"]].concat(),
        "",
    ));
    let codex = [
        "--repo",
        "--via",
        "file",
        "--provider",
        "codex",
        "--model",
        "gpt-example",
        "--yes",
    ];
    assert_ok(&setup(&sandbox, &codex, ""));
    let plan = assert_ok(&setup(&sandbox, &cli, "\ny\n"));
    assert!(plan.contains("[haiku]"), "{plan}");
    assert_eq!(
        sandbox.git(&["config", "--local", "diffnib.model"]).trim(),
        "haiku"
    );
    assert_ok(&setup(&sandbox, &cli, "0\ny\n"));
    assert!(
        !sandbox
            .git(&["config", "--local", "--name-only", "--list"])
            .lines()
            .any(|k| k == "diffnib.model")
    );
    assert_ok(&setup(&sandbox, &codex, ""));
    let plan = assert_ok(&setup(&sandbox, &cli, "\nn\n"));
    assert!(plan.contains("[provider default]"), "{plan}");
}

#[test]
fn setup_skips_discovery_for_explicit_models_dry_runs_and_unattended_setup() {
    let sandbox = Sandbox::new();
    for (options, answers) in [
        (&["--model", "opus"][..], "y\n"),
        (&["--dry-run"][..], "\n"),
        (&["--yes"][..], ""),
    ] {
        let args = [
            &["--repo", "--via", "file", "--provider", "claude-code"][..],
            options,
        ]
        .concat();
        assert_ok(&setup(&sandbox, &args, answers));
        assert!(!sandbox.provider_started(), "{options:?}");
    }
}

#[test]
fn guided_setup_asks_shows_the_plan_and_fills_the_next_commit() {
    let sandbox = Sandbox::new();
    // This repository; Claude Code; model; the first place offered, when there is a choice.
    let place = if has_config_hooks(&sandbox) {
        "1\n"
    } else {
        ""
    };
    let stderr = assert_ok(&setup(&sandbox, &[], &format!("1\n{place}1\nhaiku\ny\n")));
    assert!(
        stderr.contains("Secrets are not removed"),
        "the person should be told what is sent:\n{stderr}"
    );
    assert_eq!(
        sandbox.git(&["config", "--local", "diffnib.model"]).trim(),
        "haiku"
    );
    assert!(sandbox.hook_path().exists(), "{stderr}");
    assert_generates(&sandbox, "new.txt");
}

#[test]
fn setup_that_is_declined_cut_short_or_a_dry_run_changes_nothing() {
    let place = if has_config_hooks(&Sandbox::new()) {
        "1\n"
    } else {
        ""
    };
    let declined = format!("1\n{place}1\n\nn\n");
    let cases: [(&str, &[&str], &str); 4] = [
        ("declined", &[], &declined),
        ("input ends", &[], "1\n"),
        ("repository dry run", &["--repo", "--yes", "--dry-run"], ""),
        ("global dry run", &["--global", "--yes", "--dry-run"], ""),
    ];
    for (name, args, answers) in cases {
        let sandbox = Sandbox::new();
        let config = sandbox.config_bytes();
        setup(&sandbox, args, answers);
        assert_eq!(sandbox.config_bytes(), config, "{name}: repository config");
        assert!(!sandbox.repo.join(".git/hooks").exists(), "{name}: hooks");
        assert_eq!(fs::read(&sandbox.gitconfig).unwrap(), b"", "{name}: global");
        assert!(!sandbox.home.join(".config").exists(), "{name}: home");
    }
}

#[test]
fn setup_without_answers_needs_a_scope_and_an_api_model() {
    let sandbox = Sandbox::new();
    for args in [
        &["--yes"][..],
        &["--yes", "--repo", "--provider", "openai"],
        &["--yes", "--repo", "--model", " "],
    ] {
        let output = setup(&sandbox, args, "");
        assert!(!output.status.success(), "{args:?} should be refused");
    }
    assert!(!sandbox.hook_path().exists());
}

#[test]
fn setup_works_beside_an_existing_hook_and_uninstall_gives_it_back() {
    let sandbox = Sandbox::new();
    let own = own_hook(&sandbox, &sandbox.hook_path());
    let args = [REPO, &["--via", "file"]].concat();
    assert_ok(&setup(&sandbox, &args, ""));
    // A second run refreshes the lines instead of adding them again.
    assert_ok(&setup(&sandbox, &args, ""));

    assert_generates(&sandbox, "new.txt");
    assert_eq!(times_own_hook_ran(&sandbox), 1);

    uninstall(&sandbox, &[]);
    assert_eq!(fs::read_to_string(sandbox.hook_path()).unwrap(), own);
}

#[test]
fn setup_leaves_hooks_it_cannot_extend_byte_for_byte() {
    type Prepare = fn(&Sandbox);
    let cases: [(&str, Prepare); 3] = [
        ("another language", |sandbox| {
            fs::write(sandbox.hook_path(), "#!/usr/bin/env python3\nprint()\n").unwrap();
            fs::set_permissions(sandbox.hook_path(), fs::Permissions::from_mode(0o755)).unwrap();
        }),
        ("turned off", |sandbox| {
            fs::write(sandbox.hook_path(), "#!/bin/sh\nexit 1\n").unwrap();
        }),
        ("a symlink", |sandbox| {
            let target = sandbox.path("target");
            write_script(&target, "exit 0\n");
            symlink(target, sandbox.hook_path()).unwrap();
        }),
    ];
    for (name, prepare) in cases {
        let sandbox = Sandbox::new();
        fs::create_dir_all(sandbox.repo.join(".git/hooks")).unwrap();
        prepare(&sandbox);
        let before = fs::read(sandbox.hook_path()).unwrap();
        let config = sandbox.config_bytes();
        let args = [REPO, &["--via", "file"]].concat();
        let output = setup(&sandbox, &args, "");
        assert!(!output.status.success(), "{name}: should be refused");
        assert_eq!(fs::read(sandbox.hook_path()).unwrap(), before, "{name}");
        assert_eq!(sandbox.config_bytes(), config, "{name}: config");
    }
}

#[test]
fn install_refuses_a_hook_that_is_a_symlink_even_to_diffnib_own_script() {
    let sandbox = Sandbox::new();
    sandbox.install();
    let target = sandbox.path("target");
    fs::rename(sandbox.hook_path(), &target).unwrap();
    symlink(&target, sandbox.hook_path()).unwrap();
    assert!(!sandbox.run_install(&[]).status.success());
    assert!(sandbox.hook_path().is_symlink());
}

#[test]
fn new_personal_hook_stays_out_of_git_add_and_pre_commit_still_runs() {
    let sandbox = Sandbox::new();
    // Brackets are literal here, not a character class for the ignore rule.
    let dir = "team hooks[1]";
    sandbox.set_config("core.hooksPath", dir);
    let check = sandbox.repo.join(dir).join("pre-commit");
    let own = own_hook(&sandbox, &check);
    let exclude = sandbox.repo.join(".git/info/exclude");
    fs::create_dir_all(exclude.parent().unwrap()).unwrap();
    let original = "# local rules\r\n/scratch";
    fs::write(&exclude, original).unwrap();
    let args = [REPO, &["--via", "file"]].concat();
    let dry = assert_ok(&setup(&sandbox, &[&args[..], &["--dry-run"]].concat(), ""));
    assert!(dry.contains("info/exclude"), "{dry}");
    assert_eq!(fs::read_to_string(&exclude).unwrap(), original);
    assert!(!check.with_file_name("prepare-commit-msg").exists());
    let report = assert_ok(&setup(&sandbox, &args, ""));
    assert!(!report.contains("to share it"), "{report}");
    let once = fs::read(&exclude).unwrap();
    assert_ok(&setup(&sandbox, &args, ""));
    assert_eq!(fs::read(&exclude).unwrap(), once);
    assert!(!sandbox.repo.join(".gitignore").exists());
    sandbox.git(&["add", "."]);
    assert_eq!(
        sandbox.git(&["diff", "--cached", "--name-only"]),
        "team hooks[1]/pre-commit\n"
    );
    assert_generates(&sandbox, "new.txt");
    assert_eq!(times_own_hook_ran(&sandbox), 1);
    uninstall(&sandbox, &[]);
    assert_eq!(fs::read_to_string(&exclude).unwrap(), original);
    assert_eq!(fs::read_to_string(&check).unwrap(), own);
    assert!(!check.with_file_name("prepare-commit-msg").exists());
}

#[test]
fn install_excludes_only_its_own_path_and_respects_existing_ignore_rules() {
    for ignored in [false, true] {
        let sandbox = Sandbox::new();
        sandbox.set_config("core.hooksPath", ".githooks");
        let rule = if ignored {
            "/.githooks/prepare-commit-msg\n"
        } else {
            "/build\n"
        };
        sandbox.stage(".gitignore", rule);
        sandbox.install();
        let source = sandbox.git(&["check-ignore", "-v", ".githooks/prepare-commit-msg"]);
        assert!(
            source.contains(if ignored {
                ".gitignore:"
            } else {
                "info/exclude:"
            }),
            "{source}"
        );
        assert_eq!(
            fs::read_to_string(sandbox.repo.join(".gitignore")).unwrap(),
            rule
        );
        uninstall(&sandbox, &[]);
        assert!(!sandbox.repo.join(".git/info/exclude").exists());
    }
}

#[test]
fn uninstall_keeps_the_exclusion_until_the_last_worktree_removes_its_hook() {
    let sandbox = Sandbox::new();
    let other = sandbox.path("other");
    sandbox.git(&[
        "worktree",
        "add",
        "--detach",
        other.to_str().unwrap(),
        "HEAD",
    ]);
    sandbox.set_config("core.hooksPath", ".githooks");
    let in_other = |action: &str| {
        let output = sandbox
            .command(DIFFNIB)
            .current_dir(&other)
            .arg(action)
            .output()
            .unwrap();
        assert_ok(&output);
    };
    sandbox.install();
    in_other("install");
    let exclude = sandbox.repo.join(".git/info/exclude");
    fs::OpenOptions::new()
        .append(true)
        .open(&exclude)
        .unwrap()
        .write_all(b"/scratch\n")
        .unwrap();
    uninstall(&sandbox, &[]);
    assert!(other.join(".githooks/prepare-commit-msg").is_file());
    assert_eq!(
        sandbox.git(&["-C", other.to_str().unwrap(), "status", "--porcelain"]),
        ""
    );
    in_other("uninstall");
    assert_eq!(fs::read(&exclude).unwrap(), b"/scratch\n");
}

#[test]
fn explicit_gitignore_inclusion_cannot_expose_a_personal_hook() {
    let sandbox = Sandbox::new();
    sandbox.set_config("core.hooksPath", ".githooks");
    sandbox.stage(".gitignore", "!/.githooks/prepare-commit-msg\n");
    let before = sandbox.config_bytes();
    let output = setup(&sandbox, &[REPO, &["--via", "file"]].concat(), "");
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("ignore"));
    assert_eq!(sandbox.config_bytes(), before);
    assert!(!sandbox.repo.join(".githooks/prepare-commit-msg").exists());
    assert!(!sandbox.repo.join(".git/info/exclude").exists());
}

#[test]
fn committed_hooks_directory_runs_diffnib_only_for_people_who_opted_in() {
    let sandbox = Sandbox::new();
    let hook = sandbox.repo.join(".githooks/prepare-commit-msg");
    own_hook(&sandbox, &hook);
    sandbox.set_config("core.hooksPath", ".githooks");
    // The committed lines find diffnib by name.
    let args = [REPO, &["--via", "file"]].concat();
    let stderr = assert_ok(&setup(&sandbox, &args, ""));
    assert!(stderr.contains("not on your PATH"), "{stderr}");
    symlink(DIFFNIB, sandbox.bin.join("diffnib")).unwrap();
    let stderr = assert_ok(&setup(&sandbox, &args, ""));
    assert!(!stderr.contains("not on your PATH"), "{stderr}");
    let text = fs::read_to_string(&hook).unwrap();
    assert!(
        !text.contains(DIFFNIB),
        "a shared file must not name a path of this computer:\n{text}"
    );
    sandbox.git(&["add", ".githooks"]);
    assert_generates(&sandbox, "new.txt");

    // Uninstall opts this person out and leaves the committed file to everyone else.
    uninstall(&sandbox, &[]);
    assert_eq!(fs::read_to_string(&hook).unwrap(), text);
    fs::remove_file(&sandbox.provider_marker).unwrap();
    sandbox.stage("other.txt", "other\n");
    sandbox.commit(&[], true);
    assert!(
        !sandbox.provider_started(),
        "a colleague's diff must not be sent"
    );
    assert_eq!(times_own_hook_ran(&sandbox), 2);
}

#[test]
fn husky_gets_its_own_script_and_the_generated_directory_is_left_alone() {
    let sandbox = Sandbox::new();
    // What Husky 9 sets up: Git runs a generated file, which runs the script beside its directory.
    let generated = sandbox.repo.join(".husky/_/prepare-commit-msg");
    fs::create_dir_all(generated.parent().unwrap()).unwrap();
    write_script(
        &generated,
        "s=$(dirname \"$(dirname \"$0\")\")/prepare-commit-msg\n[ ! -f \"$s\" ] && exit 0\nsh -e \"$s\" \"$@\"\n",
    );
    let before = fs::read(&generated).unwrap();
    // Husky's scripts have no shebang.
    let script = sandbox.repo.join(".husky/prepare-commit-msg");
    let own = format!("echo ran >> '{}'\n", trace(&sandbox).display());
    fs::write(&script, &own).unwrap();
    sandbox.set_config("core.hooksPath", ".husky/_");
    symlink(DIFFNIB, sandbox.bin.join("diffnib")).unwrap();

    assert_ok(&setup(&sandbox, &[REPO, &["--via", "file"]].concat(), ""));
    assert_generates(&sandbox, "new.txt");
    assert_eq!(times_own_hook_ran(&sandbox), 1);
    assert_eq!(fs::read(&generated).unwrap(), before);

    uninstall(&sandbox, &[]);
    assert_eq!(fs::read_to_string(&script).unwrap(), own);
}

#[test]
fn pre_commit_keeps_its_file_and_diffnib_goes_where_pre_commit_runs_it() {
    let sandbox = Sandbox::new();
    fs::create_dir_all(sandbox.repo.join(".git/hooks")).unwrap();
    // pre-commit's own file runs the .legacy hook beside it before the configured hooks.
    write_script(
        &sandbox.hook_path(),
        "# File generated by pre-commit: https://pre-commit.com\n\"$0.legacy\" \"$@\"\n",
    );
    let before = fs::read(sandbox.hook_path()).unwrap();
    assert_ok(&setup(&sandbox, &[REPO, &["--via", "file"]].concat(), ""));
    assert_eq!(fs::read(sandbox.hook_path()).unwrap(), before);
    assert_generates(&sandbox, "new.txt");

    uninstall(&sandbox, &[]);
    assert!(
        !sandbox
            .repo
            .join(".git/hooks/prepare-commit-msg.legacy")
            .exists()
    );
    assert_eq!(fs::read(sandbox.hook_path()).unwrap(), before);
}

#[test]
fn lefthook_gets_a_personal_file_and_an_existing_one_is_not_edited() {
    let sandbox = Sandbox::new();
    fs::write(sandbox.repo.join("lefthook.yml"), "pre-commit: {}\n").unwrap();
    let local = sandbox.repo.join("lefthook-local.yml");
    let args = [REPO, &["--via", "file"]].concat();
    let stderr = assert_ok(&setup(&sandbox, &args, ""));
    assert!(stderr.contains("lefthook install"), "{stderr}");
    assert!(fs::read_to_string(&local).unwrap().contains(DIFFNIB));
    assert_eq!(
        sandbox.git(&["check-ignore", "lefthook-local.yml"]),
        "lefthook-local.yml\n"
    );
    uninstall(&sandbox, &[]);
    assert!(!local.exists());

    fs::write(&local, "commit-msg: {}\n").unwrap();
    assert!(!setup(&sandbox, &args, "").status.success());
    assert_eq!(fs::read_to_string(&local).unwrap(), "commit-msg: {}\n");
}

#[test]
fn lefthook_placeholder_for_a_missing_source_counts_as_no_source() {
    let sandbox = Sandbox::new();
    sandbox.stage("new.txt", "new\n");
    let file = sandbox.path("message");
    fs::write(&file, "").unwrap();
    let output = sandbox
        .command(DIFFNIB)
        .args(["hook", file.to_str().unwrap(), "{2}"])
        .output()
        .unwrap();
    assert_ok(&output);
    assert!(fs::read_to_string(&file).unwrap().starts_with(GENERATED));
}

#[test]
fn config_hook_runs_beside_every_kind_of_hooks_directory() {
    let sandbox = Sandbox::new();
    if !has_config_hooks(&sandbox) {
        return;
    }
    own_hook(&sandbox, &sandbox.hook_path());
    own_hook(&sandbox, &sandbox.repo.join(".githooks/prepare-commit-msg"));
    // An existing hook file is reason enough to choose Git's configuration.
    let before = fs::read(sandbox.hook_path()).unwrap();
    assert_ok(&setup(&sandbox, REPO, ""));
    assert_eq!(fs::read(sandbox.hook_path()).unwrap(), before);
    assert_generates(&sandbox, "one.txt");
    sandbox.set_config("core.hooksPath", ".githooks");
    assert_generates(&sandbox, "two.txt");
    assert_eq!(times_own_hook_ran(&sandbox), 2);

    uninstall(&sandbox, &[]);
    fs::remove_file(&sandbox.provider_marker).unwrap();
    sandbox.stage("three.txt", "three\n");
    sandbox.commit(&[], true);
    assert!(!sandbox.provider_started());
}

#[test]
fn setup_run_again_keeps_one_hook_in_the_place_chosen() {
    let sandbox = Sandbox::new();
    if !has_config_hooks(&sandbox) {
        return;
    }
    let configured = || {
        let config = String::from_utf8(sandbox.config_bytes()).unwrap();
        config.contains("command =")
    };
    assert_ok(&setup(&sandbox, &[REPO, &["--via", "config"]].concat(), ""));
    assert_ok(&setup(&sandbox, REPO, ""));
    assert!(configured() && !sandbox.hook_path().exists());
    assert_ok(&setup(&sandbox, &[REPO, &["--via", "file"]].concat(), ""));
    assert!(!configured() && sandbox.hook_path().exists());
}

/// Global setup must reach a repository, keep that repository's own hooks, and be undone fully.
fn assert_global_setup_round_trip(sandbox: &Sandbox) {
    own_hook(sandbox, &sandbox.hook_path());
    own_hook(sandbox, &sandbox.repo.join(".git/hooks/pre-commit"));
    assert_ok(&setup(sandbox, GLOBAL, ""));
    let config = sandbox.config_bytes();
    assert_generates(sandbox, "one.txt");
    assert_eq!(times_own_hook_ran(sandbox), 2, "both of the user's hooks");
    assert_eq!(
        sandbox.config_bytes(),
        config,
        "nothing is saved per repository"
    );

    // One repository can be left out.
    fs::remove_file(&sandbox.provider_marker).unwrap();
    sandbox.set_config("diffnib.enabled", "false");
    sandbox.stage("two.txt", "two\n");
    sandbox.commit(&[], true);
    assert!(!sandbox.provider_started(), "opted out");
    sandbox.git(&["config", "--unset", "diffnib.enabled"]);

    uninstall(sandbox, &["--global"]);
    sandbox.commit(&[], true);
    assert!(!sandbox.provider_started(), "uninstalled");
    let left = fs::read_to_string(&sandbox.gitconfig).unwrap();
    assert!(
        !left.contains("hook") && !left.contains("enabled"),
        "global Git configuration should hold only the provider:\n{left}"
    );
}

#[test]
fn global_setup_through_git_configuration() {
    let sandbox = Sandbox::new();
    if has_config_hooks(&sandbox) {
        assert_global_setup_round_trip(&sandbox);
        assert!(!sandbox.home.join(".config/diffnib").exists());
    }
}

#[test]
fn global_setup_on_older_git_keeps_each_repository_own_hooks() {
    let sandbox = Sandbox::new();
    offer_git_before_2_54(&sandbox);
    assert_global_setup_round_trip(&sandbox);
}

#[test]
fn older_git_global_setup_joins_the_directory_already_configured() {
    let sandbox = Sandbox::new();
    offer_git_before_2_54(&sandbox);
    let directory = sandbox.home.join("my-hooks");
    let own = own_hook(&sandbox, &directory.join("prepare-commit-msg"));
    sandbox.set_global_config("core.hooksPath", "~/my-hooks");
    // One repository cannot have the shared file to itself.
    assert!(!setup(&sandbox, REPO, "").status.success());
    assert_ok(&setup(&sandbox, GLOBAL, ""));
    assert_generates(&sandbox, "one.txt");
    assert_eq!(times_own_hook_ran(&sandbox), 1);

    uninstall(&sandbox, &["--global"]);
    let hook = directory.join("prepare-commit-msg");
    assert_eq!(fs::read_to_string(hook).unwrap(), own);
    let path = sandbox.git(&["config", "--global", "core.hooksPath"]);
    assert_eq!(path.trim(), "~/my-hooks");
}

#[test]
fn a_moved_binary_never_stops_a_commit() {
    for via in ["file", "config"] {
        let sandbox = Sandbox::new();
        if via == "config" && !has_config_hooks(&sandbox) {
            continue;
        }
        let binary = sandbox.path("moved-diffnib");
        fs::copy(DIFFNIB, &binary).unwrap();
        let output = sandbox
            .command(&binary)
            .args(["setup", "--repo", "--yes", "--via", via])
            .output()
            .unwrap();
        assert_ok(&output);
        fs::remove_file(&binary).unwrap();
        sandbox.stage("new.txt", "new\n");
        sandbox.git(&["commit", "-q", "-m", "Mine"]);
        assert_eq!(sandbox.last_subject(), "Mine", "{via}");
    }
}

#[test]
fn claude_code_command_gets_its_exact_arguments_with_and_without_a_model() {
    let sandbox = Sandbox::new();
    sandbox.stage("change.txt", "change\n");
    assert_eq!(
        printed_message(&sandbox.generate()),
        format!("{GENERATED}\n")
    );
    assert_eq!(
        sandbox.provider_args(),
        [
            "--print",
            "--output-format",
            "json",
            "--tools",
            "",
            "--strict-mcp-config",
            "--mcp-config",
            "{\"mcpServers\":{}}",
            "--no-session-persistence",
            "--safe-mode",
        ]
    );
    sandbox.set_config("diffnib.model", "claude-example");
    assert_eq!(
        printed_message(&sandbox.generate()),
        format!("{GENERATED}\n")
    );
    assert_eq!(
        sandbox.provider_args(),
        [
            "--print",
            "--output-format",
            "json",
            "--tools",
            "",
            "--strict-mcp-config",
            "--mcp-config",
            "{\"mcpServers\":{}}",
            "--no-session-persistence",
            "--safe-mode",
            "--model",
            "claude-example",
        ]
    );
}

/// A Codex stand-in reply: the JSON events the Codex adapter reads for a completed turn.
const CODEX_REPLY: &str = r#"printf '%s\n' '{"type":"item.completed","item":{"type":"agent_message","text":"Generated subject"}}' '{"type":"turn.completed"}'
"#;

#[test]
fn codex_command_gets_its_exact_arguments_with_and_without_a_model() {
    let sandbox = Sandbox::new();
    sandbox.write_stand_in("codex", CODEX_REPLY);
    sandbox.set_config("diffnib.provider", "codex");
    sandbox.stage("change.txt", "change\n");
    assert_eq!(
        printed_message(&sandbox.generate()),
        format!("{GENERATED}\n")
    );
    assert_eq!(
        sandbox.provider_args(),
        [
            "exec",
            "--json",
            "--color",
            "never",
            "--ephemeral",
            "--sandbox",
            "read-only",
            "--skip-git-repo-check",
            "--ignore-user-config",
            "--ignore-rules",
            "-",
        ]
    );
    sandbox.set_config("diffnib.model", "codex-example");
    assert_eq!(
        printed_message(&sandbox.generate()),
        format!("{GENERATED}\n")
    );
    assert_eq!(
        sandbox.provider_args(),
        [
            "exec",
            "--json",
            "--color",
            "never",
            "--ephemeral",
            "--sandbox",
            "read-only",
            "--skip-git-repo-check",
            "--ignore-user-config",
            "--ignore-rules",
            "--model",
            "codex-example",
            "-",
        ]
    );
}

/// A Grok Build stand-in reply: plain text, which the Grok Build adapter uses as the message.
const GROK_REPLY: &str = "printf '%s\\n' 'Generated subject'\n";

#[test]
fn grok_build_command_gets_its_exact_arguments_with_and_without_a_model() {
    let sandbox = Sandbox::new();
    sandbox.write_stand_in("grok", GROK_REPLY);
    sandbox.set_config("diffnib.provider", "grok-build");
    sandbox.stage("change.txt", "change\n");
    assert_eq!(
        printed_message(&sandbox.generate()),
        format!("{GENERATED}\n")
    );
    assert_eq!(
        sandbox.provider_args(),
        [
            "--output-format",
            "plain",
            "--tools",
            "",
            "--permission-mode",
            "dontAsk",
            "--no-memory",
            "--no-subagents",
            "--disable-web-search",
            "--max-turns",
            "1",
            "-p",
        ]
    );
    sandbox.set_config("diffnib.model", "grok-example");
    assert_eq!(
        printed_message(&sandbox.generate()),
        format!("{GENERATED}\n")
    );
    assert_eq!(
        sandbox.provider_args(),
        [
            "--output-format",
            "plain",
            "--tools",
            "",
            "--permission-mode",
            "dontAsk",
            "--no-memory",
            "--no-subagents",
            "--disable-web-search",
            "--max-turns",
            "1",
            "--model",
            "grok-example",
            "-p",
        ]
    );
}
