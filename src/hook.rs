use crate::{Provider, Settings, generate, git};
use anyhow::{Context, Result, bail};
use std::{fs, io::Write, path::Path};

const MARKER: &str = "# Installed by DiffNib v1";
/// Git's line separating the message from the diff it appends for a verbose commit.
const SCISSORS: &str = "------------------------ >8 ------------------------";

/// Matches as Git does when it cuts the message: marker, one space, the line and nothing else.
fn is_scissors(line: &[u8], comment: &str) -> bool {
    line.strip_prefix(comment.as_bytes())
        .and_then(|rest| rest.strip_prefix(b" "))
        == Some(SCISSORS.as_bytes())
}

/// Whether the buffer holds only what Git itself writes for an empty message. When in doubt it
/// does not, so the user's text is left alone. Only the diff in Git's verbose footer may hold
/// bytes that are not UTF-8; anywhere else they may be the user's, even on a marker line.
fn is_empty_message(buffer: &[u8], comment: &str, cleanup: Option<&str>) -> bool {
    let starts_blank = buffer.starts_with(b"\n");
    // Other cleanup modes keep marker lines in the commit, so one at the top may be the user's
    // subject. Git starts its own text with an empty line.
    let strips_comments = matches!(cleanup, None | Some("default" | "strip"));
    if !strips_comments && !buffer.is_empty() && !starts_blank {
        return false;
    }
    let lines: Vec<&[u8]> = buffer.split(|byte| *byte == b'\n').collect();
    // Recognise Git's footer by its position: Git's own buffer starts with an empty line, and its
    // guidance comment follows the scissors line. Any other scissors line is one more comment, and
    // text below it belongs to the message.
    let footer = lines.windows(2).position(|pair| {
        starts_blank && is_scissors(pair[0], comment) && pair[1].starts_with(comment.as_bytes())
    });
    let head = footer.unwrap_or(lines.len());
    // Git's diff follows the footer's comment lines. Without a diff, all of the buffer must be UTF-8.
    let guidance = lines[head..]
        .iter()
        .take_while(|line| line.starts_with(comment.as_bytes()));
    let diff = head + guidance.count();
    let has_diff = lines
        .get(diff)
        .is_some_and(|line| line.starts_with(b"diff --") || line.starts_with(b"Submodule "));
    let decodable = if has_diff { diff } else { lines.len() };
    lines[..decodable]
        .iter()
        .enumerate()
        .all(|(at, line)| match std::str::from_utf8(line) {
            Ok(text) => at >= head || text.trim().is_empty() || text.starts_with(comment),
            Err(_) => false,
        })
}

fn managed(path: &Path) -> bool {
    fs::read_to_string(path).is_ok_and(|s| s.lines().nth(1) == Some(MARKER))
}

fn check_existing(path: &Path) -> Result<()> {
    if fs::symlink_metadata(path).is_ok() && (path.is_symlink() || !managed(path)) {
        bail!(
            "refusing to overwrite or remove existing hook {}",
            path.display()
        );
    }
    Ok(())
}

fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

pub fn install(provider: Option<Provider>, model: Option<&str>) -> Result<()> {
    git::output(&["rev-parse", "--show-toplevel"])?;
    let path = git::path("hooks/prepare-commit-msg")?;
    check_existing(&path)?;
    let executable = std::env::current_exe()?.canonicalize()?;
    let executable = executable
        .to_str()
        .context("executable path must be UTF-8")?;
    if executable.contains(['\n', '\r']) {
        bail!("executable path cannot contain newlines");
    }
    let script = format!(
        "#!/bin/sh\n{MARKER}\nif [ \"${{DIFFNIB_SKIP:-}}\" = 1 ]; then exit 0; fi\n{} hook \"$@\" || {{\n  printf '%s\\n' 'diffnib: hook unavailable; write your message normally' >&2\n}}\nexit 0\n",
        quote(executable)
    );
    let parent = path.parent().context("hook has no parent directory")?;
    fs::create_dir_all(parent)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(script.as_bytes())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.as_file()
            .set_permissions(fs::Permissions::from_mode(0o755))?;
    }
    file.persist(&path).context("cannot install hook")?;
    if let Some(provider) = provider {
        git::output(&["config", "--local", "diffnib.provider", provider.name()])?;
    }
    if let Some(model) = model {
        git::output(&["config", "--local", "diffnib.model", model])?;
    }
    eprintln!("diffnib: installed {}", path.display());
    Ok(())
}

pub fn uninstall() -> Result<()> {
    let path = git::path("hooks/prepare-commit-msg")?;
    check_existing(&path)?;
    if path.exists() {
        fs::remove_file(&path)?;
    }
    eprintln!("diffnib: removed hook (configuration retained)");
    Ok(())
}

pub async fn prepare(path: &Path, source: Option<&str>) -> Result<()> {
    if std::env::var("DIFFNIB_SKIP").as_deref() == Ok("1") || source.is_some() {
        return Ok(());
    }
    let original = fs::read(path).context("cannot read commit message file")?;
    let comment = git::comment_marker()?;
    // Preserve templates and existing messages; only an empty editor buffer is populated. The
    // whole buffer is not decoded: a verbose footer may hold a staged file in another encoding.
    if !is_empty_message(
        &original,
        comment,
        git::config("commit.cleanup")?.as_deref(),
    ) {
        return Ok(());
    }
    let settings = Settings::load(None, None)?;
    let message = generate(&settings).await?;
    if fs::read(path)? != original {
        bail!("message file changed during generation; refusing to overwrite it");
    }
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.as_file()
        .set_permissions(fs::metadata(path)?.permissions())?;
    file.write_all(message.as_bytes())?;
    if !original.is_empty() {
        file.write_all(b"\n")?;
        file.write_all(&original)?;
    }
    file.persist(path)
        .context("cannot replace commit message file")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::quote;

    #[test]
    fn quotes_hook_executable_with_spaces_and_apostrophes() {
        assert_eq!(
            quote("/Dev Tools/it's/diffnib"),
            r"'/Dev Tools/it'\''s/diffnib'"
        );
    }
}
