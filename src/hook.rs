use crate::{Provider, Settings, generate, git};
use anyhow::{Context, Result, bail};
use std::{fs, io::Write, path::Path};

const MARKER: &str = "# Installed by DiffNib v1";
/// Git's line separating the message from the diff it appends for a verbose commit.
const SCISSORS: &str = "------------------------ >8 ------------------------";

/// Matches as Git does when it cuts the message: marker, one space, the line and nothing else.
fn is_scissors(line: &str, comment: &str) -> bool {
    line.strip_prefix(comment)
        .and_then(|rest| rest.strip_prefix(' '))
        == Some(SCISSORS)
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
    let text = std::str::from_utf8(&original).context("message file is not UTF-8")?;
    let comment = git::comment_marker()?;
    // Preserve templates and existing messages; only an empty editor buffer is populated.
    // For a verbose commit, only the text above the scissors line is the message.
    if text
        .split('\n')
        .take_while(|line| !is_scissors(line, comment))
        .any(|line| !line.trim().is_empty() && !line.starts_with(comment))
    {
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
