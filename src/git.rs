use anyhow::{Context, Result, bail};
use std::{
    collections::HashMap,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::OnceLock,
};

type Snapshot<T> = OnceLock<std::result::Result<T, String>>;

static CONFIG: Snapshot<HashMap<String, String>> = OnceLock::new();
static COMMENT: Snapshot<String> = OnceLock::new();

/// Git's standard output, which must be UTF-8. Use it for anything DiffNib acts on.
pub fn output(args: &[&str]) -> Result<String> {
    String::from_utf8(run(args)?).context("Git output is not UTF-8")
}

/// Git's standard output with each undecodable byte replaced by U+FFFD. Use it only for text
/// that is sent to the provider as context.
pub fn output_lossy(args: &[&str]) -> Result<String> {
    Ok(String::from_utf8_lossy(&run(args)?).into_owned())
}

fn run(args: &[&str]) -> Result<Vec<u8>> {
    let output = Command::new("git")
        .args(args)
        .output()
        .context("cannot run git")?;
    if !output.status.success() {
        bail!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(output.stdout)
}

pub fn config(key: &str) -> Result<Option<String>> {
    let values = CONFIG
        .get_or_init(|| load_config().map_err(|error| error.to_string()))
        .as_ref()
        .map_err(|message| anyhow::anyhow!("{message}"))?;
    Ok(values.get(&key.to_ascii_lowercase()).cloned())
}

/// Whether the person has left DiffNib on here. Any of Git's words for false in `diffnib.enabled`
/// turns off a hook that serves every repository.
pub fn enabled() -> Result<bool> {
    Ok(!config("diffnib.enabled")?.is_some_and(|value| {
        ["false", "no", "off", "0", ""].contains(&value.to_ascii_lowercase().as_str())
    }))
}

/// The value Git holds now in one scope ("local", "global" or "system"), or None. Unlike
/// `config`, it sees what this process has just written.
pub fn get(scope: &str, key: &str) -> Result<Option<String>> {
    let scope = format!("--{scope}");
    optional(&["config", &scope, "--get", key])
}

/// The value that counts here, whichever scope it comes from.
pub fn effective(key: &str) -> Result<Option<String>> {
    optional(&["config", "--get", key])
}

/// Git's answer without its line ending, or None when it exits 1 to say there is none.
fn optional(args: &[&str]) -> Result<Option<String>> {
    let output = Command::new("git")
        .args(args)
        .output()
        .context("cannot run git")?;
    match output.status.code() {
        Some(0) => {
            let text = String::from_utf8(output.stdout).context("Git output is not UTF-8")?;
            Ok(Some(text.strip_suffix('\n').unwrap_or(&text).to_owned()))
        }
        Some(1) => Ok(None),
        _ => bail!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        ),
    }
}

/// The scope `core.hooksPath` takes effect from, or None when it is not set.
pub fn hooks_path_scope() -> Result<Option<String>> {
    Ok(
        optional(&["config", "--show-scope", "--get", "core.hooksPath"])?
            .and_then(|line| line.split_once('\t').map(|(scope, _)| scope.to_owned())),
    )
}

/// The global `core.hooksPath` with `~` expanded.
pub fn global_hooks_path() -> Result<Option<PathBuf>> {
    Ok(optional(&[
        "config",
        "--global",
        "--type=path",
        "--get",
        "core.hooksPath",
    ])?
    .map(PathBuf::from))
}

/// Whether this Git runs hooks named in its configuration, as Git does from 2.54.
pub fn has_config_hooks() -> Result<bool> {
    let text = output(&["version"])?;
    let mut numbers = text
        .split_whitespace()
        .nth(2)
        .unwrap_or_default()
        .split('.')
        .map(|part| part.parse::<u32>().unwrap_or(0));
    let version = (numbers.next().unwrap_or(0), numbers.next().unwrap_or(0));
    Ok(version >= (2, 54))
}

pub fn in_work_tree() -> bool {
    output(&["rev-parse", "--is-inside-work-tree"]).is_ok_and(|text| text.trim() == "true")
}

/// Whether Git leaves the file out of commits because an ignore rule names it.
pub fn ignores(path: &Path) -> Result<bool> {
    succeeds(&["check-ignore", "--quiet", "--"], path)
}

/// Whether the file is in the index, so other people get it with the repository.
pub fn tracks(path: &Path) -> Result<bool> {
    succeeds(
        &["--literal-pathspecs", "ls-files", "--error-unmatch", "--"],
        path,
    )
}

fn succeeds(args: &[&str], path: &Path) -> Result<bool> {
    let status = Command::new("git")
        .args(args)
        .arg(path)
        .output()
        .context("cannot run git")?
        .status;
    match status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => bail!(
            "cannot check Git tracking or ignore rules for {}",
            path.display()
        ),
    }
}

/// The marker the installed Git puts before its own comment lines, byte for byte.
pub fn comment_marker() -> Result<&'static str> {
    COMMENT
        .get_or_init(|| load_comment_marker().map_err(|error| error.to_string()))
        .as_deref()
        .map_err(|message| anyhow::anyhow!("{message}"))
}

fn load_comment_marker() -> Result<String> {
    let mut settings = config_values("^core\\.comment(char|string)$")?;
    let is_auto = |(_, value): &(String, String)| value.eq_ignore_ascii_case("auto");
    if settings.iter().any(is_auto) {
        // Git before 2.45 ignores core.commentString; later the last of the two settings wins.
        if commented(&["-c", "core.commentString=//"])? != "//" {
            settings.retain(|(key, _)| key == "core.commentchar");
        }
        // A commit whose message is still empty resolves "auto" to "#". stripspace may instead
        // report an earlier setting, so do not ask it.
        if settings.last().is_some_and(is_auto) {
            return Ok("#".into());
        }
    }
    // Ask Git rather than interpret the value: which setting counts depends on its version.
    commented(&[])
}

/// Has Git comment out one line, and returns what it put before the separating space.
fn commented(options: &[&str]) -> Result<String> {
    const LINE: &str = " x\n";
    let mut child = Command::new("git")
        .args(options)
        .args(["stripspace", "--comment-lines"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("cannot run git")?;
    // Git may reject its configuration before it reads; its exit status reports that.
    let _ = child
        .stdin
        .take()
        .context("git has no input")?
        .write_all(LINE.trim_start().as_bytes());
    let result = child.wait_with_output()?;
    if !result.status.success() {
        bail!(
            "cannot read Git's comment marker: {}",
            String::from_utf8_lossy(&result.stderr).trim()
        );
    }
    let text = String::from_utf8(result.stdout).context("Git comment marker is not UTF-8")?;
    Ok(text
        .strip_suffix(LINE)
        .context("cannot read Git's comment marker")?
        .to_owned())
}

/// Matching settings in the order Git reads them, with their values as Git holds them.
fn config_values(pattern: &str) -> Result<Vec<(String, String)>> {
    // Let Git resolve scopes/includes/command overrides.
    let result = Command::new("git")
        .args(["config", "--null", "--get-regexp", pattern])
        .output()?;
    if result.status.code() == Some(1) {
        return Ok(Vec::new());
    }
    if !result.status.success() {
        bail!("cannot read DiffNib Git configuration");
    }
    let output = String::from_utf8(result.stdout).context("Git config is not UTF-8")?;
    Ok(output
        .split_terminator('\0')
        .map(|record| {
            // NUL separates records; only the first newline separates key from value.
            let (key, value) = record.split_once('\n').unwrap_or((record, ""));
            (key.to_ascii_lowercase(), value.to_owned())
        })
        .collect())
}

fn load_config() -> Result<HashMap<String, String>> {
    // Reuse one snapshot. Last occurrence wins, matching `git config --get` for scalar values.
    Ok(config_values("^(diffnib\\.|commit\\.cleanup$)")?
        .into_iter()
        .map(|(key, value)| (key, value.trim_end().to_owned()))
        .collect())
}

fn path(name: &str) -> Result<PathBuf> {
    let path = PathBuf::from(
        output(&["rev-parse", "--path-format=absolute", "--git-path", name])?.trim_end(),
    );
    // Git before 2.31 does not know --path-format=absolute. It echoes the option and then prints a
    // relative path, which must never become the location of a hook. Only a root is asked for: on
    // Windows, Git may leave the drive letter out, and is_absolute() would refuse that usable path.
    if !path.has_root() {
        bail!("Git did not return an absolute path for {name}; DiffNib needs Git 2.31 or newer");
    }
    Ok(path)
}

/// Where Git looks for a hook. Only the directory goes through Git, which would replace a hook that
/// is a symlink with the file it points to, and hide that it is one.
pub fn hook_path(name: &str) -> Result<PathBuf> {
    Ok(path("hooks")?.join(name))
}

/// The committer as `commit -s` writes it in a sign-off: `Name <email>`, as the bytes Git writes.
/// The name may not be UTF-8 (Git writes a Latin-1 name in its own bytes), so these are not decoded.
pub fn committer_identity() -> Result<Vec<u8>> {
    identity("GIT_COMMITTER_IDENT")
}

/// The author as Git's own help text names it: `Name <email>`, as the bytes Git writes. Inside the
/// hook, Git has already applied `--author` and the `GIT_AUTHOR_*` variables to it.
pub fn author_identity() -> Result<Vec<u8>> {
    identity("GIT_AUTHOR_IDENT")
}

/// One identity from `git var`, as `Name <email>`, with the bytes Git writes. `git var` adds the
/// date and zone after the email, which neither line Git writes has, so they are dropped.
fn identity(variable: &str) -> Result<Vec<u8>> {
    let mut ident = run(&["var", variable])?;
    let end = ident
        .iter()
        .rposition(|byte| *byte == b'>')
        .with_context(|| format!("Git gave no identity for {variable}"))?;
    ident.truncate(end + 1);
    Ok(ident)
}

pub struct StagedDiff {
    pub text: String,
    pub truncated: bool,
}

fn diff_args(format: &str) -> Vec<&str> {
    // Disable external diff programs and text conversion drivers from repository config.
    // diff.relative would hide files above the current directory and shorten paths, so the
    // whole staged change is read with -c. --no-relative would be refused by Git versions that
    // predate it; an unknown -c setting is ignored, and -c wins over config files and environment.
    // --ignore-submodules=none does the same for diff.ignoreSubmodules and submodule ignore settings,
    // which would otherwise hide a staged submodule update that git commit still records.
    vec![
        "-c",
        "diff.relative=false",
        "diff",
        "--cached",
        "--ignore-submodules=none",
        "--no-ext-diff",
        "--no-textconv",
        "--no-color",
        "--no-renames",
        format,
        "--",
    ]
}

pub fn staged_stat() -> Result<String> {
    output_lossy(&diff_args("--shortstat"))
}

fn patch(exclude_generated: bool) -> Result<String> {
    let mut args = diff_args("--unified=3");
    if exclude_generated {
        args.extend([
            ":(top)",
            ":(top,exclude,glob)**/Cargo.lock",
            ":(top,exclude,glob)**/package-lock.json",
            ":(top,exclude,glob)**/pnpm-lock.yaml",
            ":(top,exclude,glob)**/yarn.lock",
            ":(top,exclude,glob)**/bun.lock",
            ":(top,exclude,glob)**/bun.lockb",
            ":(top,exclude,glob)**/uv.lock",
            ":(top,exclude,glob)**/poetry.lock",
            ":(top,exclude,glob)**/Gemfile.lock",
            ":(top,exclude,glob)**/composer.lock",
            ":(top,exclude,glob)**/go.sum",
            ":(top,exclude,glob)**/*.min.js",
            ":(top,exclude,glob)**/*.min.css",
            ":(top,exclude,glob)**/*.js.map",
            ":(top,exclude,glob)**/*.css.map",
        ]);
    }
    output_lossy(&args)
}

// Keep whole lines and UTF-8 characters; never send a broken hunk line or filename.
fn prefix(text: &str, budget: usize) -> &str {
    if text.len() <= budget {
        return text;
    }
    let mut end = budget.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..text[..end].rfind('\n').map_or(0, |i| i + 1)]
}

pub fn staged_diff(limit: usize) -> Result<StagedDiff> {
    // The budget counts the decoded text, which is what is sent.
    let diff = patch(false).or_else(|error| {
        // Outside a repository Git treats diff as --no-index and prints its entire usage.
        // Only probe on failure so an ordinary commit needs no extra Git process.
        run(&["rev-parse", "--git-dir"]).context("run DiffNib inside a Git repository")?;
        Err(error)
    })?;
    if diff.trim().is_empty() {
        bail!("no staged changes. Use `git add <file>` to stage a change, then try again");
    }
    if diff.len() <= limit {
        return Ok(StagedDiff {
            text: diff,
            truncated: false,
        });
    }
    let summary = output_lossy(&diff_args("--numstat"))?;
    let summary = format!("Changed files (added/deleted line counts):\n{summary}");
    let mut text = prefix(&summary, limit / 3).to_owned();
    let mut has_context = text.lines().count() > 1;
    text.push_str(prefix(
        "\nPatch excerpts (lockfiles/minified assets omitted):\n",
        limit - text.len(),
    ));
    let patches = patch(true)?;
    let starts: Vec<usize> = patches
        .match_indices("diff --git ")
        .filter(|(i, _)| *i == 0 || patches.as_bytes()[i - 1] == b'\n')
        .map(|(i, _)| i)
        .chain(std::iter::once(patches.len()))
        .collect();
    let count = starts.len() - 1;
    for (i, range) in starts.windows(2).enumerate() {
        let patch = &patches[range[0]..range[1]];
        let budget = (limit - text.len()) / (count - i);
        const OMITTED: &str = "[remaining patch lines omitted]\n";
        if patch.len() <= budget {
            text.push_str(patch);
            has_context = true;
        } else if budget >= OMITTED.len() {
            let excerpt = prefix(patch, budget - OMITTED.len());
            has_context |= !excerpt.is_empty();
            text.push_str(excerpt);
            text.push_str(OMITTED);
        }
    }
    if !has_context {
        bail!(
            "diffnib.maxDiffBytes is too small to include staged change context; raise the budget"
        );
    }
    eprintln!(
        "diffnib: large staged diff ({} bytes); using {} bytes of abbreviated context",
        diff.len(),
        text.len()
    );
    Ok(StagedDiff {
        text,
        truncated: true,
    })
}

pub fn branch() -> Result<Option<String>> {
    let result = Command::new("git")
        .args(["symbolic-ref", "--quiet", "--short", "HEAD"])
        .output()?;
    if result.status.code() == Some(1) {
        return Ok(None); // Detached HEAD has no branch-derived ticket.
    }
    if !result.status.success() {
        bail!("cannot determine the current branch");
    }
    Ok(Some(String::from_utf8(result.stdout)?.trim_end().into()))
}

pub fn recent_messages(count: usize) -> Result<Vec<String>> {
    if count == 0 {
        return Ok(Vec::new());
    }
    let head = Command::new("git")
        .args(["rev-parse", "--verify", "--quiet", "HEAD"])
        .output()?;
    if head.status.code() == Some(1) {
        return Ok(Vec::new()); // An unborn branch has no examples yet.
    }
    if !head.status.success() {
        bail!("cannot resolve HEAD for recent commit context");
    }
    // Messages are only style examples: ask for UTF-8 whatever i18n.logOutputEncoding says, and
    // replace any bytes that still cannot be decoded, rather than refusing the whole history.
    let messages = output_lossy(&[
        "log",
        "--encoding=UTF-8",
        "--no-show-signature",
        "--no-color",
        "--no-merges",
        &format!("--max-count={count}"),
        "--format=%B%x00",
        "HEAD",
        "--",
    ])?;
    Ok(messages
        .split('\0')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(2000).collect())
        .collect())
}

#[cfg(test)]
mod tests {
    use super::{output, output_lossy};

    #[test]
    fn strict_output_refuses_undecodable_bytes_that_lossy_output_replaces() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let file = dir.path().join("config");
        std::fs::write(&file, b"[a]\n\tb = caf\xe9\n").expect("write config");
        let file = file.to_str().expect("UTF-8 temporary path");
        let args = ["config", "--file", file, "--get", "a.b"];

        let error = output(&args).expect_err("strict output should refuse Latin-1 bytes");
        assert!(
            format!("{error:#}").contains("Git output is not UTF-8"),
            "{error:#}"
        );
        assert_eq!(output_lossy(&args).unwrap(), "caf\u{FFFD}\n");
        assert!(output_lossy(&["no-such-command"]).is_err());
    }
}
