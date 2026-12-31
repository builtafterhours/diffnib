use crate::Provider;
use anyhow::{Context, Result, bail};
use clap::{Subcommand, ValueEnum};
use keyring::{Entry, Error};
use std::{
    env,
    io::{self, Read},
};

const SERVICE: &str = "diffnib";
const MAX_KEY_BYTES: usize = 16384;

#[derive(Clone, Copy, ValueEnum)]
pub enum ApiProvider {
    Anthropic,
    Openai,
    GrokBuildApi,
    Cursor,
}

impl From<ApiProvider> for Provider {
    fn from(provider: ApiProvider) -> Self {
        match provider {
            ApiProvider::Anthropic => Self::Anthropic,
            ApiProvider::Openai => Self::Openai,
            ApiProvider::GrokBuildApi => Self::GrokBuildApi,
            ApiProvider::Cursor => Self::Cursor,
        }
    }
}

impl ApiProvider {
    /// The provider's API credentials, or None for one that uses its CLI's login.
    pub fn of(provider: Provider) -> Option<Self> {
        match provider {
            Provider::Anthropic => Some(Self::Anthropic),
            Provider::Openai => Some(Self::Openai),
            Provider::GrokBuildApi => Some(Self::GrokBuildApi),
            Provider::Cursor => Some(Self::Cursor),
            Provider::ClaudeCode | Provider::Codex | Provider::GrokBuild => None,
        }
    }

    /// Whether the environment has a key, without looking at its value or the saved one.
    pub fn in_environment(self) -> bool {
        env::var_os(self.variable()).is_some()
    }

    fn name(self) -> &'static str {
        Provider::from(self).name()
    }

    fn variable(self) -> &'static str {
        match self {
            Self::Anthropic => "ANTHROPIC_API_KEY",
            Self::Openai => "OPENAI_API_KEY",
            Self::GrokBuildApi | Self::Cursor => {
                let (primary, fallback) = if matches!(self, Self::Cursor) {
                    ("CURSOR_API_KEY", "GROK_BUILD_API_KEY")
                } else {
                    ("GROK_BUILD_API_KEY", "CURSOR_API_KEY")
                };
                if env::var_os(primary).is_none() && env::var_os(fallback).is_some() {
                    fallback
                } else {
                    primary
                }
            }
        }
    }
}

#[derive(Subcommand)]
pub enum AuthCommand {
    /// Save an API key using a hidden terminal prompt (not a command argument).
    Login {
        #[arg(long, value_enum)]
        provider: ApiProvider,
        /// Read a single key from stdin instead of prompting (for secret managers).
        #[arg(long)]
        stdin: bool,
    },
    /// Show the effective credential source, never its value; does not contact the API.
    Status {
        #[arg(long, value_enum)]
        provider: ApiProvider,
    },
    /// Remove the saved key; an environment override is not removed.
    Logout {
        #[arg(long, value_enum)]
        provider: ApiProvider,
    },
}

fn validate(value: &str) -> Result<()> {
    if value.is_empty()
        || value.len() > MAX_KEY_BYTES
        || !value.bytes().all(|c| c.is_ascii_graphic())
    {
        bail!(
            "API key must be nonempty ASCII text without whitespace (at most {MAX_KEY_BYTES} bytes)"
        );
    }
    Ok(())
}

fn environment(provider: ApiProvider) -> Result<Option<String>> {
    match env::var(provider.variable()) {
        Ok(value) => {
            validate(&value).with_context(|| {
                format!(
                    "invalid {}; unset it to use a saved credential",
                    provider.variable()
                )
            })?;
            Ok(Some(value))
        }
        Err(env::VarError::NotPresent) => Ok(None),
        Err(_) => bail!("{} must contain valid ASCII text", provider.variable()),
    }
}

fn entry(provider: ApiProvider) -> Result<Entry> {
    // Unsupported targets must not silently use keyring's in-memory mock backend.
    if !cfg!(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "windows",
        target_os = "linux",
        target_os = "freebsd",
        target_os = "openbsd"
    )) {
        bail!(
            "OS credential storage is unsupported on this platform; use {}",
            provider.variable()
        );
    }
    // Both spellings share the original Cursor keyring entry.
    let account = match provider {
        ApiProvider::GrokBuildApi => "cursor",
        _ => provider.name(),
    };
    Entry::new(SERVICE, account)
        .map_err(|_| anyhow::anyhow!("cannot initialize OS credential storage"))
}

fn stored(provider: ApiProvider) -> Result<Option<String>> {
    match entry(provider)?.get_password() {
        Ok(value) => {
            validate(&value)
                .context("saved API key is invalid; save it again with diffnib auth login")?;
            Ok(Some(value))
        }
        Err(Error::NoEntry) => Ok(None),
        // Some backend errors contain secret bytes: never format or chain them into logs.
        Err(_) => bail!(
            "cannot read OS credential storage; unlock it or set {}",
            provider.variable()
        ),
    }
}

pub fn available(provider: ApiProvider) -> Result<Option<String>> {
    if let Some(value) = environment(provider)? {
        return Ok(Some(value));
    }
    stored(provider)
}

pub fn key(provider: ApiProvider) -> Result<String> {
    available(provider)?.with_context(|| {
        format!(
            "no API key available; run `diffnib auth login --provider {}` or set {}",
            provider.name(),
            provider.variable()
        )
    })
}

pub fn prompt(provider: ApiProvider) -> Result<String> {
    let value = rpassword::prompt_password(format!("{} API key (hidden): ", provider.name()))
        .context("cannot read hidden input; run in a terminal or use --stdin")?;
    validate(&value)?;
    Ok(value)
}

pub fn save(provider: ApiProvider, value: &str) -> Result<()> {
    validate(value)?;
    entry(provider)?.set_password(value).map_err(|_| {
        anyhow::anyhow!("cannot save API key; unlock or configure your OS credential store")
    })?;
    eprintln!(
        "diffnib: saved {} API key in OS credential storage",
        provider.name()
    );
    Ok(())
}

pub fn run(command: AuthCommand) -> Result<()> {
    match command {
        AuthCommand::Login { provider, stdin } => {
            let value = if stdin {
                let mut value = String::new();
                io::stdin()
                    .take((MAX_KEY_BYTES + 3) as u64)
                    .read_to_string(&mut value)
                    .map_err(|_| anyhow::anyhow!("cannot read API key from stdin"))?;
                // Permit one trailing LF or CRLF from a secret manager, not multiple lines.
                value
                    .strip_suffix("\r\n")
                    .or_else(|| value.strip_suffix('\n'))
                    .unwrap_or(&value)
                    .to_owned()
            } else {
                prompt(provider)?
            };
            save(provider, &value)?;
            if env::var_os(provider.variable()).is_some() {
                eprintln!(
                    "diffnib: {} is still set and overrides the saved key",
                    provider.variable()
                );
            }
        }
        AuthCommand::Status { provider } => {
            let source = if environment(provider)?.is_some() {
                "environment override"
            } else if stored(provider)?.is_some() {
                "OS credential store"
            } else {
                "not configured"
            };
            println!("{}: {source} (API access not verified)", provider.name());
        }
        AuthCommand::Logout { provider } => {
            match entry(provider)?.delete_credential() {
                Ok(()) | Err(Error::NoEntry) => (),
                Err(_) => bail!("cannot remove API key from OS credential storage"),
            }
            eprintln!("diffnib: removed saved {} API key", provider.name());
            if env::var_os(provider.variable()).is_some() {
                eprintln!(
                    "diffnib: {} is still set; unset it to stop using that key",
                    provider.variable()
                );
            }
        }
    }
    Ok(())
}
