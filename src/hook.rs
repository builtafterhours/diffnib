use crate::{Provider, Settings, generate, git, place};
use anyhow::{Context, Result, bail};
use clap::ValueEnum;
use std::{cell::OnceCell, fs, io::Write, path::Path};

pub const MARKER: &str = "# Installed by DiffNib v1";
/// Git's line separating the message from the diff it appends for a verbose commit.
const SCISSORS: &str = "------------------------ >8 ------------------------";
/// Git's identity for a sign-off or its author line, as `Name <email>` bytes.
type Identity = fn() -> Result<Vec<u8>>;

/// Matches as Git does when it cuts the message: marker, one space, the line and nothing else.
fn is_scissors(line: &[u8], comment: &str) -> bool {
    line.strip_prefix(comment.as_bytes())
        .and_then(|rest| rest.strip_prefix(b" "))
        == Some(SCISSORS.as_bytes())
}

/// Whether a line is surely a comment. A marker holding a letter or digit, as `S` or `Signed-` does,
/// may also begin a line of text such as the trailer "Signed-off-by: ...". Git follows its marker
/// with a space, a tab or nothing, so only such a line counts. If the marker holds a colon too, it
/// may be a trailer's whole key, which leaves no way to tell the two apart: no line counts.
/// Other markers, such as `#`, match any line that begins with them.
fn is_comment_line(line: &[u8], comment: &str) -> bool {
    let Some(rest) = line.strip_prefix(comment.as_bytes()) else {
        return false;
    };
    if !comment.contains(|c: char| c.is_ascii_alphanumeric()) {
        return true;
    }
    !comment.contains(':') && matches!(rest.first(), None | Some(b' ' | b'\t'))
}

/// Whether an undecodable line is Git's own author line: the comment marker, one space, a label of
/// UTF-8 text, then the author's identity byte for byte to the end of the line. The label's words
/// are not compared, because Git translates them. Git's label ends with a colon, or a full-width
/// colon in its Chinese translations, and then only spaces, at least one, that line the name up.
/// Without the colon, a longer name ending in the author's, such as "Dr Jos\xe9", would leave the
/// label "Dr " and pass. A tab after the colon is not Git's.
fn is_author_line(line: &[u8], comment: &str, identity: &[u8]) -> bool {
    let Some(rest) = line
        .strip_prefix(comment.as_bytes())
        .and_then(|rest| rest.strip_prefix(b" "))
    else {
        return false;
    };
    let Some(label) = rest.strip_suffix(identity) else {
        return false;
    };
    let Ok(label) = std::str::from_utf8(label) else {
        return false;
    };
    let words = label.trim_end_matches(' ');
    words.len() < label.len() && words.ends_with([':', '\u{ff1a}'])
}

/// Whether the buffer holds only what Git itself writes for an empty message. When in doubt it
/// does not, so the user's text is left alone. Every line above Git's footer must be UTF-8 and
/// blank or a comment, except that Git's own author line may hold the author's name undecoded. The
/// footer is not inspected: its diff may hold a file in another encoding.
fn is_empty_message(buffer: &[u8], comment: &str, cleanup: Option<&str>, author: Identity) -> bool {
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
        starts_blank && is_scissors(pair[0], comment) && is_comment_line(pair[1], comment)
    });
    let above = &lines[..footer.unwrap_or(lines.len())];
    // Git is asked for the author at most once, and only when an undecodable line needs it.
    let identity = OnceCell::new();
    let author_identity = || identity.get_or_init(|| author().ok()).as_deref();
    above.iter().enumerate().all(|(index, line)| {
        match std::str::from_utf8(line) {
            Ok(text) => text.trim().is_empty() || is_comment_line(line, comment),
            // Git writes the author's name as its own bytes, below a bare comment line. Any other
            // undecodable line is the user's, and is kept.
            Err(_) => {
                is_comment_line(line, comment)
                    && index > 0
                    && above[index - 1] == comment.as_bytes()
                    && author_identity()
                        .is_some_and(|identity| is_author_line(line, comment, identity))
            }
        }
    })
}

/// The start of the sign-off `commit -s` gives an empty message: two blank lines, then the trailer.
const SIGN_OFF_START: &[u8] = b"\n\nSigned-off-by: ";

/// Whether the buffer is Git's empty message with only the committer's own sign-off, as
/// `commit -s` writes it: the sign-off line is the committer's identity byte for byte, and what
/// follows it is nothing or starts with a blank line and passes `is_empty_message`. Git is asked for
/// the committer only when the buffer starts as such a sign-off does, so other commits never reach
/// it. Another sign-off, a trailer under it or any other text makes the buffer the user's.
fn is_signed_off_empty_message(
    buffer: &[u8],
    comment: &str,
    cleanup: Option<&str>,
    committer: Identity,
    author: Identity,
) -> bool {
    let Some(rest) = buffer.strip_prefix(SIGN_OFF_START) else {
        return false;
    };
    // An identity Git cannot give leaves the buffer alone, like any other doubt.
    let Ok(mut line) = committer() else {
        return false;
    };
    line.push(b'\n');
    let Some(after) = rest.strip_prefix(line.as_slice()) else {
        return false;
    };
    (after.is_empty() || after.starts_with(b"\n"))
        && is_empty_message(after, comment, cleanup, author)
}

pub fn managed(path: &Path) -> bool {
    fs::read_to_string(path).is_ok_and(|s| s.lines().nth(1) == Some(MARKER))
}

pub fn check_existing(path: &Path) -> Result<()> {
    if fs::symlink_metadata(path).is_ok() && (path.is_symlink() || !managed(path)) {
        bail!(
            "refusing to overwrite or remove existing hook {}; diffnib setup can work beside it",
            path.display()
        );
    }
    Ok(())
}

pub fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// Reports after a change has been written. The caller may have closed stderr, and the change
/// still stands, so a failed write is ignored instead of panicking with the install half done.
pub fn report(message: &str) {
    let _ = writeln!(std::io::stderr(), "{message}");
}

/// Warns when the effective provider needs a model and none is set. It never fails the install: if
/// the settings cannot be read or name an unknown provider, it stays silent.
fn warn_missing_model() {
    let Ok(configured) = git::config("diffnib.provider") else {
        return;
    };
    let provider = match configured {
        Some(name) => match Provider::from_str(&name, false) {
            Ok(provider) => provider,
            Err(_) => return,
        },
        None => Provider::ClaudeCode,
    };
    if !provider.needs_model() {
        return;
    }
    let Ok(model) = git::config("diffnib.model") else {
        return;
    };
    if model.is_some_and(|model| !model.trim().is_empty()) {
        return;
    }
    report(&format!(
        "diffnib: {} needs a model; set one with git config --local diffnib.model MODEL",
        provider.name()
    ));
}

/// This program's own path, as hooks will name it.
pub fn executable() -> Result<String> {
    let executable = std::env::current_exe()?.canonicalize()?;
    let executable = executable
        .to_str()
        .context("executable path must be UTF-8")?;
    if executable.contains(['\n', '\r']) {
        bail!("executable path cannot contain newlines");
    }
    Ok(executable.to_owned())
}

/// A hook file that is all DiffNib's. `then` is shell that runs after it, also when it is skipped.
pub fn script(executable: &str, then: &str) -> String {
    format!(
        "#!/bin/sh\n{MARKER}\nif [ \"${{DIFFNIB_SKIP:-}}\" != 1 ]; then\n  {} hook \"$@\" || {{\n    printf '%s\\n' 'diffnib: hook unavailable; write your message normally' >&2\n  }}\nfi\n{then}exit 0\n",
        quote(executable)
    )
}

pub fn install(provider: Option<Provider>, model: Option<&str>) -> Result<()> {
    // Checked first, so a refused install changes nothing: no hook, no directory, no configuration.
    if model.is_some_and(|model| model.trim().is_empty()) {
        bail!("model cannot be empty");
    }
    git::output(&["rev-parse", "--show-toplevel"])?;
    let path = git::hook_path("prepare-commit-msg")?;
    check_existing(&path)?;
    place::write(&path, &script(&executable()?, ""), true)?;
    if let Some(provider) = provider {
        git::output(&["config", "--local", "diffnib.provider", provider.name()])?;
    }
    if let Some(model) = model {
        git::output(&["config", "--local", "diffnib.model", model])?;
    }
    report(&format!("diffnib: installed {}", path.display()));
    warn_missing_model();
    Ok(())
}

pub fn uninstall(global: bool) -> Result<()> {
    let (changes, note) = if global {
        (place::global_removal()?, None)
    } else {
        place::repo_removal()?
    };
    for change in &changes {
        change.apply()?;
    }
    for line in place::describe(&changes)? {
        report(&format!("diffnib: {line}"));
    }
    if let Some(note) = note {
        report(&format!("diffnib: {note}"));
    }
    report(if changes.is_empty() {
        "diffnib: nothing to remove"
    } else {
        "diffnib: removed hook (provider and model settings retained)"
    });
    Ok(())
}

pub async fn prepare(path: &Path, source: Option<&str>) -> Result<()> {
    // Lefthook passes its placeholder on unchanged when Git names no source.
    let source = source.filter(|source| *source != "{2}");
    if std::env::var("DIFFNIB_SKIP").as_deref() == Ok("1") || source.is_some() || !git::enabled()? {
        return Ok(());
    }
    let original = fs::read(path).context("cannot read commit message file")?;
    let comment = git::comment_marker()?;
    // Preserve templates and existing messages; only an empty editor buffer is populated, or one
    // holding only the committer's sign-off from `commit -s`. The whole buffer is not decoded: a
    // verbose footer may hold a staged file in another encoding.
    let cleanup = git::config("commit.cleanup")?;
    let cleanup = cleanup.as_deref();
    if !is_empty_message(&original, comment, cleanup, git::author_identity)
        && !is_signed_off_empty_message(
            &original,
            comment,
            cleanup,
            git::committer_identity,
            git::author_identity,
        )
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
