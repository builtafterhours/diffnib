mod auth;
mod git;
mod hook;
mod place;
mod provider;
mod rules;
mod setup;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand, ValueEnum};
use std::{path::PathBuf, time::Duration};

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
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Store, inspect, or remove API credentials in the OS credential store.
    Auth {
        #[command(subcommand)]
        command: auth::AuthCommand,
    },
    /// Print a message for the staged changes without committing anything.
    Generate {
        #[arg(long, value_enum)]
        provider: Option<Provider>,
        #[arg(long)]
        model: Option<String>,
    },
    /// Set DiffNib up step by step, in one repository or all of them, beside any hooks you have.
    Setup(setup::Options),
    /// Install a repository-local prepare-commit-msg hook.
    Install {
        #[arg(long, value_enum)]
        provider: Option<Provider>,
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

async fn generate(settings: &Settings) -> Result<String> {
    let diff = git::staged_diff(settings.max_diff_bytes)?;
    let rules = rules::Rules::load()?;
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
        Command::Generate { provider, model } => {
            print!("{}", generate(&Settings::load(provider, model)?).await?);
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
