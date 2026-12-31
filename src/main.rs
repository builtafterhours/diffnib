mod auth;
mod git;
mod hook;
mod place;
mod provider;
mod rules;
mod setup;

use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand, ValueEnum};
use std::{io::Write, path::PathBuf, time::Duration};

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum Provider {
    ClaudeCode,
    Anthropic,
    Codex,
    Openai,
    GrokBuild,
    GrokBuildApi,
    Cursor,
}

impl Provider {
    fn name(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude-code",
            Self::Anthropic => "anthropic",
            Self::Codex => "codex",
            Self::Openai => "openai",
            Self::GrokBuild => "grok-build",
            Self::GrokBuildApi => "grok-build-api",
            Self::Cursor => "cursor",
        }
    }

    /// Whether the provider has no account default model, so generation needs one set.
    fn needs_model(self) -> bool {
        matches!(self, Self::Anthropic | Self::Openai)
    }
}

#[derive(Parser)]
#[command(
    version,
    about,
    after_help = "Try it in a Git repository
  git add <file>       Stage the changes you want to describe
  diffnib preview      Check the inputs locally
  diffnib generate     Send them to your provider and print a draft

After `diffnib install`, run `git commit` without -m to review the draft."
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Args)]
struct GenerationOptions {
    /// Use this provider once (default from Git config, then claude-code).
    #[arg(long, value_enum)]
    provider: Option<Provider>,
    /// Override the saved model once. Required for Anthropic and OpenAI if unset.
    #[arg(long)]
    model: Option<String>,
}

#[derive(Subcommand)]
enum Command {
    /// Store, inspect, or remove API credentials in the OS credential store.
    Auth {
        #[command(subcommand)]
        command: auth::AuthCommand,
    },
    /// Inspect staged changes and settings locally without contacting a provider.
    Preview {
        #[command(flatten)]
        options: GenerationOptions,
        /// Print the exact prompt instead of a summary. It may contain secrets.
        #[arg(long)]
        prompt: bool,
    },
    /// Send staged changes to the provider and print a draft without committing.
    Generate {
        #[command(flatten)]
        options: GenerationOptions,
    },
    /// Set DiffNib up step by step, in one repository or all of them, beside any hooks you have.
    Setup(setup::Options),
    /// Install a repository-local prepare-commit-msg hook.
    Install {
        /// Save this provider in the repository's Git config.
        #[arg(long, value_enum)]
        provider: Option<Provider>,
        /// Save this model locally. Omitting it keeps any existing model setting.
        #[arg(long)]
        model: Option<String>,
    },
    /// Remove only what DiffNib installed.
    Uninstall {
        /// Undo a setup for all repositories instead of this one.
        #[arg(long)]
        global: bool,
    },
    /// Called by Git; failures leave the original message untouched.
    #[command(hide = true)]
    Hook {
        message_file: PathBuf,
        source: Option<String>,
        commit: Option<String>,
    },
}

pub struct Settings {
    provider: Provider,
    model: Option<String>,
    timeout: Duration,
    max_diff_bytes: usize,
}

impl Settings {
    fn load(provider: Option<Provider>, model: Option<String>) -> Result<Self> {
        let provider = match provider {
            Some(value) => value,
            None => Provider::from_str(
                &git::config("diffnib.provider")?.unwrap_or_else(|| "claude-code".into()),
                false,
            )
            .map_err(anyhow::Error::msg)?,
        };
        let model = model.or(git::config("diffnib.model")?);
        if model.as_ref().is_some_and(|m| m.trim().is_empty()) {
            bail!("model cannot be empty");
        }
        let seconds: u64 = git::config("diffnib.timeoutSeconds")?
            .unwrap_or_else(|| "120".into())
            .parse()
            .context("diffnib.timeoutSeconds must be a positive integer")?;
        let max_diff_bytes = git::config("diffnib.maxDiffBytes")?
            .unwrap_or_else(|| "100000".into())
            .parse()
            .context("diffnib.maxDiffBytes must be a positive integer")?;
        if seconds == 0 || seconds > 3600 || max_diff_bytes == 0 {
            bail!("timeout must be 1..3600 seconds and maxDiffBytes must be positive");
        }
        Ok(Self {
            provider,
            model,
            timeout: Duration::from_secs(seconds),
            max_diff_bytes,
        })
    }
}

fn inputs(settings: &Settings) -> Result<(git::StagedDiff, rules::Rules)> {
    Ok((
        git::staged_diff(settings.max_diff_bytes)?,
        rules::Rules::load()?,
    ))
}

fn preview(settings: &Settings, prompt: bool) -> Result<()> {
    let (diff, rules) = inputs(settings)?;
    if prompt {
        // Keep stdout byte-for-byte identical to the provider input, without a final newline.
        std::io::stdout().write_all(rules.prompt(&diff)?.as_bytes())?;
        return Ok(());
    }
    let model = match &settings.model {
        Some(model) => model.escape_debug().to_string(),
        None if settings.provider.needs_model() => {
            "required for generation (pass --model <id>)".into()
        }
        None => "provider default".into(),
    };
    let coverage = if diff.truncated {
        "abbreviated"
    } else {
        "full"
    };
    writeln!(
        std::io::stdout(),
        "Local preview · nothing sent\n\n\
         Provider    {}\n\
         Model       {model}\n\
         Staged      {}\n\
         Patch       {} bytes ({coverage})\n\
         {}\n\n\
         Use `diffnib preview --prompt` to inspect the exact text. It may contain secrets.",
        settings.provider.name(),
        git::staged_stat()?.trim(),
        diff.text.len(),
        rules.summary()?
    )?;
    Ok(())
}

async fn generate(settings: &Settings) -> Result<String> {
    let (diff, rules) = inputs(settings)?;
    let prompt = rules.prompt(&diff)?;
    let text = provider::generate(settings, &prompt).await?;
    let message = text.trim();
    if message.is_empty() || message.len() > 16000 || message.contains('\0') {
        bail!("provider returned an empty, oversized, or invalid message");
    }
    if message.starts_with("```") || message.lines().next().is_some_and(|s| s.starts_with('#')) {
        bail!("provider returned Markdown instead of a commit message");
    }
    rules.finish(message)
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let cli = Cli::parse();
    let is_hook = matches!(cli.command, Command::Hook { .. });
    let result = run(cli.command).await;
    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("diffnib: {error:#}");
            if is_hook {
                eprintln!("diffnib: original message preserved; write your message normally");
                std::process::ExitCode::SUCCESS
            } else {
                std::process::ExitCode::FAILURE
            }
        }
    }
}

async fn run(command: Command) -> Result<()> {
    match command {
        Command::Auth { command } => auth::run(command)?,
        Command::Preview { options, prompt } => {
            preview(&Settings::load(options.provider, options.model)?, prompt)?;
        }
        Command::Generate { options } => {
            print!(
                "{}",
                generate(&Settings::load(options.provider, options.model)?).await?
            );
        }
        Command::Install { provider, model } => hook::install(provider, model.as_deref())?,
        Command::Setup(options) => setup::run(&options).await?,
        Command::Uninstall { global } => hook::uninstall(global)?,
        Command::Hook {
            message_file,
            source,
            ..
        } => {
            hook::prepare(&message_file, source.as_deref()).await?;
        }
    }
    Ok(())
}
