//! Provider adapters. Each adapter turns a prompt into message text; shared
//! helpers below handle the transports (HTTPS JSON APIs and local CLIs).

use crate::{
    Provider, Settings,
    auth::{self, ApiProvider},
};
use anyhow::{Context, Result, bail};
use reqwest::{Client, Method};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::AsyncWriteExt,
    process::Command,
    time::{Instant, sleep, timeout},
};

pub async fn generate(settings: &Settings, prompt: &str) -> Result<String> {
    match settings.provider {
        Provider::ClaudeCode => claude_code(settings, prompt).await,
        Provider::Codex => codex(settings, prompt).await,
        Provider::Anthropic => anthropic(settings, prompt).await,
        Provider::Openai => openai(settings, prompt).await,
        Provider::GrokBuild => grok_build(settings, prompt).await,
        Provider::GrokBuildApi => cursor(settings, prompt, ApiProvider::GrokBuildApi).await,
        Provider::Cursor => cursor(settings, prompt, ApiProvider::Cursor).await,
    }
}

// --- Adapters -------------------------------------------------------------

async fn anthropic(settings: &Settings, prompt: &str) -> Result<String> {
    let model = required_model(settings)?;
    let response = json_response(
        client(settings.timeout)?
            .post("https://api.anthropic.com/v1/messages")
            .header("x-api-key", auth::key(ApiProvider::Anthropic)?)
            .header("anthropic-version", "2023-06-01")
            .json(&json!({"model": model, "max_tokens": 1024,
                "messages": [{"role": "user", "content": prompt}]})),
    )
    .await?;
    if response["stop_reason"] != "end_turn" {
        bail!("Anthropic response did not finish normally");
    }
    content_text(&response["content"], "text")
}

async fn openai(settings: &Settings, prompt: &str) -> Result<String> {
    let model = required_model(settings)?;
    let response = json_response(
        client(settings.timeout)?
            .post("https://api.openai.com/v1/responses")
            .bearer_auth(auth::key(ApiProvider::Openai)?)
            .json(&json!({"model": model, "input": prompt, "store": false})),
    )
    .await?;
    if response["status"] != "completed" {
        bail!("OpenAI response did not complete");
    }
    let mut parts = Vec::new();
    for item in response["output"]
        .as_array()
        .context("OpenAI response has no output")?
    {
        if item["type"] == "message" && item["role"] == "assistant" {
            parts.push(content_text(&item["content"], "output_text")?);
        }
    }
    Ok(parts.join("\n"))
}

async fn claude_code(settings: &Settings, prompt: &str) -> Result<String> {
    let mut command = Command::new(cli_program(settings, "claude")?);
    command.args([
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
    ]);
    if let Some(model) = &settings.model {
        command.args(["--model", model]);
    }
    let stdout = run_cli(settings, command, prompt).await?;
    let result: Value = serde_json::from_str(&stdout).context("invalid Claude Code JSON")?;
    if result["is_error"] == true || result["subtype"] != "success" {
        bail!("Claude Code did not finish successfully");
    }
    Ok(result["result"]
        .as_str()
        .context("Claude Code response has no result")?
        .into())
}

async fn codex(settings: &Settings, prompt: &str) -> Result<String> {
    let mut command = Command::new(cli_program(settings, "codex")?);
    command.args([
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
    ]);
    if let Some(model) = &settings.model {
        command.args(["--model", model]);
    }
    // Read the prompt from stdin; must follow all options.
    command.arg("-");
    let stdout = run_cli(settings, command, prompt).await?;
    let mut message = None;
    let mut completed = false;
    for line in stdout.lines().filter(|line| !line.trim().is_empty()) {
        let event: Value = serde_json::from_str(line).context("invalid Codex JSON event")?;
        match event["type"].as_str() {
            Some("turn.failed" | "error") => bail!("Codex failed to generate a message"),
            Some("turn.completed") => completed = true,
            Some("item.completed") if event["item"]["type"] == "agent_message" => {
                message = event["item"]["text"].as_str().map(str::to_owned);
            }
            _ => (),
        }
    }
    if !completed {
        bail!("Codex turn did not complete");
    }
    message.context("Codex response contains no final message")
}

async fn grok_build(settings: &Settings, prompt: &str) -> Result<String> {
    let mut command = Command::new(cli_program(settings, "grok")?);
    command.args([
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
    ]);
    if let Some(model) = &settings.model {
        command.args(["--model", model]);
    }
    // Without a positional prompt, single-turn mode reads stdin.
    command.arg("-p");
    run_cli(settings, command, prompt).await
}

async fn cursor(settings: &Settings, prompt: &str, provider: ApiProvider) -> Result<String> {
    let client = client(settings.timeout)?;
    let key = auth::key(provider)?;
    let start = Instant::now();
    let mut body = json!({
        "name": "DiffNib commit message",
        "prompt": {"text": prompt},
        "autoCreatePR": false
    });
    if let Some(model) = &settings.model {
        // Bare Composer IDs can default to Fast. Preserve explicit variant choices.
        body["model"] = match model.strip_suffix("[fast=false]") {
            Some(id) if !id.is_empty() => {
                json!({"id": id, "params": [{"id": "fast", "value": "false"}]})
            }
            _ => json!({"id": model}),
        };
    }
    // Omit repos/env: the cloud agent gets only the diff, never repository access.
    let created = json_response(
        client
            .post("https://api.cursor.com/v1/agents")
            .bearer_auth(&key)
            .json(&body),
    )
    .await?;
    let agent = cursor_id(&created["agent"]["id"])?;
    let run = cursor_id(&created["run"]["id"])?;
    let base = format!("https://api.cursor.com/v1/agents/{agent}");
    let result = timeout(settings.timeout.saturating_sub(start.elapsed()), async {
        loop {
            let state =
                json_response(client.get(format!("{base}/runs/{run}")).bearer_auth(&key)).await?;
            match state["status"].as_str() {
                Some("FINISHED") => {
                    return Ok(state["result"]
                        .as_str()
                        .context("Cursor run has no result")?
                        .to_owned());
                }
                Some("ERROR" | "CANCELLED" | "EXPIRED") => {
                    bail!("Cursor run failed; inspect it in your Cursor dashboard")
                }
                Some("CREATING" | "RUNNING" | "WAITING_FOR_BACKGROUND_WORK") => {
                    sleep(Duration::from_secs(2)).await
                }
                _ => bail!("Cursor returned an unknown run status"),
            }
        }
    })
    .await
    .context("Cursor generation timed out")
    .and_then(|result| result);
    // Bound cleanup separately so a timeout doesn't leave a billable run active unnoticed.
    if result.is_err() {
        let cancelled = client
            .request(Method::POST, format!("{base}/runs/{run}/cancel"))
            .bearer_auth(&key)
            .timeout(Duration::from_secs(10))
            .send()
            .await;
        if !cancelled.is_ok_and(|r| r.status().is_success() || r.status().as_u16() == 409) {
            eprintln!("diffnib: could not cancel Cursor agent {agent}; stop it in your dashboard");
        }
    }
    let archived = client
        .post(format!("{base}/archive"))
        .bearer_auth(&key)
        .timeout(Duration::from_secs(10))
        .send()
        .await;
    if !archived.is_ok_and(|r| r.status().is_success()) {
        eprintln!("diffnib: could not archive Cursor agent {agent}; manage it in your dashboard");
    }
    result
}

fn cursor_id(value: &Value) -> Result<&str> {
    let id = value
        .as_str()
        .context("Cursor response is missing an identifier")?;
    if id.is_empty()
        || !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
    {
        bail!("Cursor returned an invalid identifier");
    }
    Ok(id)
}

// --- HTTPS transport ------------------------------------------------------

fn required_model(settings: &Settings) -> Result<&str> {
    settings.model.as_deref().context(
        "API providers require a model: use --model or git config --local diffnib.model MODEL",
    )
}

fn client(duration: Duration) -> Result<Client> {
    Ok(Client::builder()
        .timeout(duration)
        .connect_timeout(Duration::from_secs(10).min(duration))
        .redirect(reqwest::redirect::Policy::none())
        .build()?)
}

async fn json_response(request: reqwest::RequestBuilder) -> Result<Value> {
    let response = request.send().await.context("provider request failed")?;
    let status = response.status();
    if !status.is_success() {
        // Error bodies can echo prompts and credentials; never include them in hook logs.
        bail!(
            "provider returned HTTP {status}; check credentials, model, quota and account access"
        );
    }
    response
        .json()
        .await
        .context("provider returned invalid JSON")
}

fn content_text(content: &Value, kind: &str) -> Result<String> {
    let content = content
        .as_array()
        .context("provider response has no content array")?;
    let parts: Vec<&str> = content
        .iter()
        .filter(|block| block["type"] == kind)
        .filter_map(|block| block["text"].as_str())
        .collect();
    if parts.is_empty() {
        bail!("provider response contains no message text");
    }
    Ok(parts.join("\n"))
}

// --- CLI transport --------------------------------------------------------

/// The program to start for a provider CLI. On Windows an npm-installed CLI is a `.cmd` file, which
/// a bare name does not find, so it is looked up here; elsewhere the bare name is used as before.
fn cli_program(settings: &Settings, name: &str) -> Result<PathBuf> {
    if cfg!(windows) {
        let diffnib = std::env::current_exe().ok();
        let beside = diffnib.as_deref().and_then(Path::parent);
        let path = std::env::var_os("PATH").unwrap_or_default();
        let path: Vec<PathBuf> = std::env::split_paths(&path).collect();
        return windows_program(settings, name, beside, &path);
    }
    Ok(name.into())
}

/// The full path of the program to start on Windows, or the error for a missing CLI. A miss never
/// falls back to the bare name: Rust would then search the relative PATH entries skipped here.
fn windows_program(
    settings: &Settings,
    name: &str,
    beside: Option<&Path>,
    path: &[PathBuf],
) -> Result<PathBuf> {
    find_windows_program(name, beside, path)
        .context("program not found")
        .with_context(|| cannot_start(settings))
}

/// Looks for `NAME.exe` in `beside`, DiffNib's own directory, where Rust also looks for a bare name
/// before PATH; then for `NAME.exe` along PATH, and only then for `NAME.cmd` along PATH. Only regular
/// files in absolute directories count: a relative or empty PATH entry could name a file in the
/// working tree.
fn find_windows_program(name: &str, beside: Option<&Path>, path: &[PathBuf]) -> Option<PathBuf> {
    let find = |directory: &Path, extension: &str| {
        let candidate = directory.join(format!("{name}.{extension}"));
        (directory.is_absolute() && candidate.is_file()).then_some(candidate)
    };
    beside
        .into_iter()
        .chain(path.iter().map(PathBuf::as_path))
        .find_map(|directory| find(directory, "exe"))
        .or_else(|| path.iter().find_map(|directory| find(directory, "cmd")))
}

fn cannot_start(settings: &Settings) -> String {
    format!(
        "cannot start {}; install and authenticate its CLI first",
        settings.provider.name()
    )
}

/// Runs a provider CLI isolated from the repository, feeds it the prompt on
/// stdin, and returns its stdout.
async fn run_cli(settings: &Settings, mut command: Command, prompt: &str) -> Result<String> {
    // Do not expose the working tree or its agent instructions as implicit context.
    let directory = tempfile::tempdir()?;
    command
        .current_dir(directory.path())
        .env("DIFFNIB_SKIP", "1")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let mut child = command.spawn().with_context(|| cannot_start(settings))?;
    let mut stdin = child.stdin.take().context("cannot open provider stdin")?;
    let (written, output) = timeout(settings.timeout, async {
        // Drain output concurrently with writing stdin to avoid pipe deadlocks.
        tokio::join!(
            async {
                stdin.write_all(prompt.as_bytes()).await?;
                stdin.shutdown().await?;
                drop(stdin);
                Ok::<(), std::io::Error>(())
            },
            child.wait_with_output()
        )
    })
    .await
    .context("provider CLI timed out")?;
    let output = output?;
    if !output.status.success() {
        bail!(
            "{} exited with {}; run the CLI directly to diagnose authentication or model access",
            settings.provider.name(),
            output.status
        );
    }
    // The CLI exited successfully without reading the whole prompt, so its reply is not used.
    if written.is_err() {
        bail!(
            "{} did not read the whole prompt, so its output was not used",
            settings.provider.name()
        );
    }
    String::from_utf8(output.stdout).context("CLI output is not UTF-8")
}

#[cfg(test)]
mod tests {
    use super::{find_windows_program, windows_program};
    use crate::{Provider, Settings};
    use std::{fs, path::PathBuf, time::Duration};
    use tempfile::TempDir;

    fn directory_with(files: &[&str]) -> TempDir {
        let directory = TempDir::new().expect("temporary directory");
        for file in files {
            fs::write(directory.path().join(file), "").expect("create file");
        }
        directory
    }

    #[test]
    fn cmd_alone_is_found() {
        let directory = directory_with(&["codex.cmd"]);
        assert_eq!(
            find_windows_program("codex", None, &[directory.path().to_path_buf()]),
            Some(directory.path().join("codex.cmd"))
        );
    }

    #[test]
    fn exe_is_preferred_to_cmd_in_the_same_directory() {
        let directory = directory_with(&["codex.exe", "codex.cmd"]);
        assert_eq!(
            find_windows_program("codex", None, &[directory.path().to_path_buf()]),
            Some(directory.path().join("codex.exe"))
        );
    }

    #[test]
    fn exe_is_preferred_to_cmd_in_an_earlier_directory() {
        let cmd_first = directory_with(&["codex.cmd"]);
        let exe_later = directory_with(&["codex.exe"]);
        let directories = [
            cmd_first.path().to_path_buf(),
            exe_later.path().to_path_buf(),
        ];
        assert_eq!(
            find_windows_program("codex", None, &directories),
            Some(exe_later.path().join("codex.exe"))
        );
    }

    #[test]
    fn relative_and_empty_directories_are_skipped() {
        // Created in the working directory, so the relative name below really holds a codex.cmd.
        let inside = TempDir::new_in(".").expect("temporary directory in the working directory");
        fs::write(inside.path().join("codex.cmd"), "").expect("create file");
        let relative = PathBuf::from(inside.path().file_name().expect("directory name"));
        let absolute = directory_with(&["codex.cmd"]);
        let directories = [
            PathBuf::new(),
            relative.clone(),
            absolute.path().to_path_buf(),
        ];
        assert_eq!(
            find_windows_program("codex", None, &directories),
            Some(absolute.path().join("codex.cmd"))
        );
        assert_eq!(
            find_windows_program("codex", None, &[PathBuf::new(), relative]),
            None
        );
    }

    #[test]
    fn only_regular_files_are_found() {
        let named_like_exe = directory_with(&[]);
        fs::create_dir(named_like_exe.path().join("codex.exe")).expect("create directory");
        let cmd = directory_with(&["codex.cmd"]);
        let directories = [
            named_like_exe.path().to_path_buf(),
            cmd.path().to_path_buf(),
        ];
        assert_eq!(
            find_windows_program("codex", None, &directories),
            Some(cmd.path().join("codex.cmd"))
        );
    }

    #[test]
    fn nothing_found_returns_none() {
        let empty = directory_with(&["codex-helper.cmd"]);
        assert_eq!(
            find_windows_program("codex", None, &[empty.path().to_path_buf()]),
            None
        );
    }

    #[test]
    fn exe_beside_diffnib_is_preferred_to_exe_and_cmd_on_path() {
        let beside = directory_with(&["codex.exe"]);
        let on_path = directory_with(&["codex.exe", "codex.cmd"]);
        let cmd_only = directory_with(&["codex.cmd"]);
        for path in [&on_path, &cmd_only] {
            assert_eq!(
                find_windows_program("codex", Some(beside.path()), &[path.path().to_path_buf()]),
                Some(beside.path().join("codex.exe"))
            );
        }
    }

    #[test]
    fn program_only_in_a_relative_directory_is_refused_with_install_advice() {
        // Created in the working directory, so the relative PATH entry really holds the programs.
        let inside = TempDir::new_in(".").expect("temporary directory in the working directory");
        let relative = PathBuf::from(inside.path().file_name().expect("directory name"));
        for (provider, name) in [(Provider::ClaudeCode, "claude"), (Provider::Codex, "codex")] {
            fs::write(relative.join(format!("{name}.exe")), "").expect("create file");
            let settings = Settings {
                provider,
                model: None,
                timeout: Duration::from_secs(1),
                max_diff_bytes: 1,
            };
            let error = windows_program(&settings, name, None, &[PathBuf::new(), relative.clone()])
                .expect_err("a program in the working tree must not be started");
            assert_eq!(
                format!("{error:#}"),
                format!(
                    "cannot start {}; install and authenticate its CLI first: program not found",
                    provider.name()
                )
            );
        }
    }
}
