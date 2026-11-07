use anyhow::{Context, Result, bail};
use std::{path::PathBuf, process::Command};

pub fn output(args: &[&str]) -> Result<String> {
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
    String::from_utf8(output.stdout).context("Git output is not UTF-8")
}

pub fn config(key: &str) -> Result<Option<String>> {
    let result = Command::new("git")
        .args(["config", "--get", key])
        .output()?;
    if result.status.code() == Some(1) {
        return Ok(None);
    }
    if !result.status.success() {
        bail!("cannot read Git config {key}");
    }
    Ok(Some(
        String::from_utf8(result.stdout)?.trim_end().to_owned(),
    ))
}

pub fn path(name: &str) -> Result<PathBuf> {
    Ok(PathBuf::from(
        output(&["rev-parse", "--path-format=absolute", "--git-path", name])?.trim_end(),
    ))
}

pub fn staged_diff(limit: usize) -> Result<String> {
    // Disable external diff programs and text conversion drivers from repository config.
    let diff = output(&[
        "diff",
        "--cached",
        "--no-ext-diff",
        "--no-textconv",
        "--no-color",
        "--no-renames",
        "--unified=3",
        "--",
    ])?;
    if diff.trim().is_empty() {
        bail!("no staged changes");
    }
    if diff.len() > limit {
        bail!(
            "staged diff is {} bytes (limit {limit}); stage a smaller commit or raise diffnib.maxDiffBytes",
            diff.len()
        );
    }
    Ok(diff)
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
    let messages = output(&[
        "log",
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
