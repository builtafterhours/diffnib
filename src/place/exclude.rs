//! Keep personal hook files in the working tree out of ordinary adds. Git shares
//! info/exclude between worktrees, so mark each exact path separately.
use super::{Change, check_unchanged, read, resolved, write};
use crate::git;
use anyhow::{Context, Result, bail, ensure};
use std::{
    fs,
    path::{Path, PathBuf},
};

pub(super) struct Location {
    exclude: PathBuf,
    relative: PathBuf,
    top: PathBuf,
}

/// A hook outside the working tree (including .git/hooks) cannot be staged.
pub(super) fn location(top: &Path, hook: &Path) -> Result<Option<Location>> {
    let path = resolved(hook);
    let top = resolved(top);
    let Ok(relative) = path.strip_prefix(&top) else {
        return Ok(None);
    };
    let common = PathBuf::from(
        git::output(&["rev-parse", "--path-format=absolute", "--git-common-dir"])?.trim_end(),
    );
    if path.starts_with(resolved(&common)) {
        return Ok(None);
    }
    Ok(Some(Location {
        exclude: common.join("info/exclude"),
        relative: relative.to_owned(),
        top,
    }))
}

/// Escape the directory as literal ignore-pattern text. The leading slash
/// anchors the rule at the root, including for a top-level Lefthook file.
fn block(relative: &Path) -> Result<String> {
    let mut pattern = String::new();
    for part in relative.iter() {
        pattern.push('/');
        let part = part.to_str().context("hook path must be UTF-8")?;
        ensure!(
            !part.contains(['\n', '\r']),
            "cannot ignore a hook path with a newline"
        );
        for c in part.chars() {
            if matches!(c, '*' | '?' | '[' | ']' | '\\') {
                pattern.push('\\');
            }
            pattern.push(c);
        }
    }
    Ok(format!(
        "# DiffNib personal hook\n{pattern}\n# End DiffNib personal hook\n"
    ))
}

/// The rule and hook form one plan. A failed hook write must not leave an
/// ignore rule hiding a file the user created while reviewing the plan.
pub struct PrivateFile {
    hook: PathBuf,
    exclude: PathBuf,
    before: Option<Vec<u8>>,
    after: String,
    pub(super) change: Option<Box<Change>>,
}

impl PrivateFile {
    pub(super) fn plan(
        hook: &Path,
        location: &Location,
        change: Option<Change>,
    ) -> Result<Option<Change>> {
        ensure!(
            !git::tracks(hook)?,
            "{} is tracked; cannot ignore it",
            hook.display()
        );
        if git::ignores(hook)? {
            return Ok(change);
        }
        let Location {
            exclude, relative, ..
        } = location;
        let before = read(exclude)?;
        let text = std::str::from_utf8(before.as_deref().unwrap_or_default())
            .context("cannot update non-UTF-8 info/exclude")?;
        let block = block(relative)?;
        ensure!(
            !text.contains(&block),
            "Git does not ignore {} despite its DiffNib rule",
            hook.display()
        );
        // When appending, own one newline so uninstall can restore even a
        // previous rule without a line ending, or a pre-existing empty file.
        let separator = if before.is_some() { "\n" } else { "" };
        let after = format!("{text}{separator}{block}");
        Ok(Some(Change::Private(Self {
            hook: hook.into(),
            exclude: exclude.clone(),
            before,
            after,
            change: change.map(Box::new),
        })))
    }

    pub(super) fn describe(&self) -> String {
        let action = self
            .change
            .as_ref()
            .map(|c| c.describe())
            .unwrap_or_else(|| format!("keep {}", self.hook.display()));
        format!(
            "{action} and ignore it locally in {}",
            self.exclude.display()
        )
    }

    pub(super) fn apply(&self) -> Result<()> {
        check_unchanged(&self.exclude, self.before.as_deref())?;
        write(&self.exclude, &self.after, false)?;
        let result = self.install();
        if result.is_err() {
            check_unchanged(&self.exclude, Some(self.after.as_bytes()))?;
            if let Some(bytes) = &self.before {
                write(&self.exclude, std::str::from_utf8(bytes)?, false)?;
            } else {
                fs::remove_file(&self.exclude)?;
            }
        }
        result
    }

    fn install(&self) -> Result<()> {
        // A negation in .gitignore takes precedence over info/exclude.
        if !git::ignores(&self.hook)? {
            bail!(
                "Git does not ignore {}. Check .gitignore or use diffnib setup --via config",
                self.hook.display()
            );
        }
        if let Some(change) = &self.change {
            change.apply()?;
        }
        Ok(())
    }
}

/// A linked worktree may still have a copy at the same relative path.
fn used_elsewhere(location: &Location) -> Result<bool> {
    // Git 2.31 has porcelain output but lacks the NUL-separated form.
    let trees = git::output(&["worktree", "list", "--porcelain", "-z"]).or_else(|_| {
        git::output(&["worktree", "list", "--porcelain"]).map(|s| s.replace('\n', "\0"))
    })?;
    for top in trees
        .split('\0')
        .filter_map(|field| field.strip_prefix("worktree "))
    {
        let root = Path::new(top);
        if resolved(root) != location.top && root.join(&location.relative).try_exists()? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Both a manager file and a plain install may be removed together. Plan a
/// single edit to the clone's exclude file, retaining unrelated rules.
pub(super) fn removal(locations: &[Location]) -> Result<Option<Change>> {
    let Some(first) = locations.first() else {
        return Ok(None);
    };
    let path = &first.exclude;
    let Some(before) = read(path)? else {
        return Ok(None);
    };
    let Ok(text) = std::str::from_utf8(&before) else {
        return Ok(None);
    };
    let mut after = text.to_owned();
    let mut created = false;
    for location in locations {
        let block = block(&location.relative)?;
        let Some((head, tail)) = after.split_once(&block) else {
            continue;
        };
        if (!head.is_empty() && !head.ends_with('\n')) || used_elsewhere(location)? {
            continue;
        }
        created |= head.is_empty();
        let head = head.strip_suffix('\n').unwrap_or(head);
        let separator = if !head.is_empty() && !head.ends_with('\n') && !tail.is_empty() {
            "\n"
        } else {
            ""
        };
        after = format!("{head}{separator}{tail}");
    }
    if after == text {
        return Ok(None);
    }
    Ok(Some(if after.is_empty() && created {
        Change::Remove {
            path: path.clone(),
            before,
        }
    } else {
        Change::Write {
            path: path.clone(),
            before: Some(before),
            after,
            executable: false,
        }
    }))
}
