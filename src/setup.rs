//! `diffnib setup`: asks where DiffNib should run and which provider to use, shows every change,
//! and makes the changes only after a yes.
use crate::{Provider, auth, git, hook, place, provider::models};
use anyhow::{Context, Result, bail};
use clap::{Args, ValueEnum};
use hook::report;
use place::Change;
use std::{
    io::{self, BufRead, Write},
    path::PathBuf,
};

#[derive(Args)]
pub struct Options {
    /// Set up only the repository you are in.
    #[arg(long, conflicts_with = "global")]
    repo: bool,
    /// Set up every repository you commit to on this computer.
    #[arg(long)]
    global: bool,
    #[arg(long, value_enum)]
    provider: Option<Provider>,
    /// Use this model without looking up the provider's model list.
    #[arg(long)]
    model: Option<String>,
    /// How one repository runs DiffNib; by default, whichever suits its hooks.
    #[arg(long, value_enum, conflicts_with = "global")]
    via: Option<Via>,
    /// Ask nothing: take the options given and the recommended answer for the rest.
    #[arg(long)]
    yes: bool,
    /// Show the changes without making them.
    #[arg(long)]
    dry_run: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Via {
    /// The hook file the repository uses: .git/hooks, .githooks, Husky, pre-commit or Lefthook.
    File,
    /// Your own Git configuration, which leaves every hook file as it is (Git 2.54 or newer).
    Config,
}

/// One line from the person. The end of input is an error, so a closed stdin changes nothing.
fn ask(question: &str) -> Result<String> {
    let mut stderr = io::stderr();
    let _ = write!(stderr, "{question} ");
    let _ = stderr.flush();
    let mut line = String::new();
    if io::stdin().lock().read_line(&mut line)? == 0 {
        bail!(
            "no answer, so nothing was changed; use --yes with --repo or --global to skip the questions"
        );
    }
    Ok(line.trim().to_owned())
}

fn confirm(question: &str) -> Result<bool> {
    loop {
        match ask(&format!("{question} [y/N]"))?
            .to_ascii_lowercase()
            .as_str()
        {
            "y" | "yes" => return Ok(true),
            "" | "n" | "no" => return Ok(false),
            _ => report("Please answer y or n."),
        }
    }
}

/// A numbered list; an empty answer takes `default`.
fn choose(title: &str, options: &[String], default: usize) -> Result<usize> {
    report(&format!("\n{title}"));
    for (index, option) in options.iter().enumerate() {
        report(&format!("  {}. {option}", index + 1));
    }
    loop {
        let answer = ask(&format!("Choose 1-{} [{}]:", options.len(), default + 1))?;
        if answer.is_empty() {
            return Ok(default);
        }
        match answer.parse::<usize>() {
            Ok(number) if (1..=options.len()).contains(&number) => return Ok(number - 1),
            _ => report("Please type one of the numbers."),
        }
    }
}

/// Whether a program of this name is on PATH, for the CLI providers.
fn on_path(program: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|path| {
        std::env::split_paths(&path).any(|directory| {
            ["", ".exe", ".cmd"]
                .iter()
                .any(|end| directory.join(format!("{program}{end}")).is_file())
        })
    })
}

fn choose_provider(current: Option<Provider>, asking: bool) -> Result<Provider> {
    let known = [
        (Provider::ClaudeCode, "Claude Code", Some("claude")),
        (Provider::Codex, "Codex CLI", Some("codex")),
        (Provider::GrokBuild, "Grok Build CLI", Some("grok")),
        (Provider::Anthropic, "Anthropic API", None),
        (Provider::Openai, "OpenAI API", None),
        (Provider::GrokBuildApi, "Grok Build Cloud Agents API", None),
    ];
    let found = known
        .iter()
        .position(|(_, _, program)| program.is_some_and(on_path));
    let default = current
        .and_then(|current| {
            known
                .iter()
                .position(|entry| entry.0.name() == current.name())
        })
        .or(found)
        .unwrap_or(0);
    if !asking {
        return Ok(current.unwrap_or(known[default].0));
    }
    let options: Vec<String> = known
        .iter()
        .map(|(provider, title, program)| {
            let state = match program {
                Some(program) if on_path(program) => format!("uses your {program} login"),
                Some(program) => format!("{program} not found on PATH"),
                None => "needs an API key; requests are charged".into(),
            };
            format!("{title} ({}): {state}", provider.name())
        })
        .collect();
    Ok(known[choose("Which provider writes the messages?", &options, default)?].0)
}

/// A newly supplied key stays in memory until the plan is accepted.
#[derive(Default)]
struct Catalogue {
    models: Vec<String>,
    pending_key: Option<(auth::ApiProvider, String)>,
}

async fn discover(provider: Provider) -> Result<Catalogue> {
    report(&format!(
        "\nLooking up models for {} without sending repository data…",
        provider.name()
    ));
    let mut pending_key = None;
    let result = if let Some(api) = auth::ApiProvider::of(provider) {
        match auth::available(api) {
            Ok(Some(key)) => models::api(api, &key).await,
            Ok(None) => {
                if !confirm(
                    "No API key found. Enter one to list models and save it if you approve setup?",
                )? {
                    return Ok(Catalogue::default());
                }
                let key = auth::prompt(api)?;
                let result = models::api(api, &key).await;
                if result.is_ok() {
                    pending_key = Some((api, key));
                } else {
                    report("The new key will not be saved.");
                }
                result
            }
            Err(error) => {
                report(&error.to_string());
                return Ok(Catalogue::default());
            }
        }
    } else {
        models::cli(provider).await
    };
    match result {
        Ok(models) => Ok(Catalogue {
            models,
            pending_key,
        }),
        Err(_) => {
            report("Could not list models. Check your login or type a model ID.");
            Ok(Catalogue::default())
        }
    }
}

fn choose_model(
    provider: Provider,
    current: Option<&str>,
    models: &[String],
    inherited: Option<&str>,
) -> Result<Option<String>> {
    let suggestion = current.or_else(|| {
        (matches!(provider, Provider::Anthropic) && models.is_empty()).then_some("claude-haiku-5-5")
    });
    let fallback = inherited
        .map(|id| format!("global model {id}"))
        .unwrap_or_else(|| "provider default".to_owned());
    let default = suggestion.or_else(|| (!provider.needs_model()).then_some(fallback.as_str()));
    let hint = default
        .map(|id| format!(" [{}]", id.escape_debug()))
        .unwrap_or_default();
    let mut offset = 0;
    const PAGE: usize = 12;
    loop {
        let end = (offset + PAGE).min(models.len());
        if !models.is_empty() {
            report("\nChoose a number or type a model ID.");
            for (i, id) in models[offset..end].iter().enumerate() {
                let variant = if id.ends_with("[fast=false]") {
                    " (Standard)"
                } else if id.ends_with("[fast=true]") {
                    " (Fast)"
                } else {
                    ""
                };
                report(&format!("  {:>2}. {id}{variant}", offset + i + 1));
            }
            if end < models.len() {
                report("   n. Next page");
            }
            if offset > 0 {
                report("   p. Previous page");
            }
        }
        if !provider.needs_model() {
            report(&format!("   0. Use {}", fallback.escape_debug()));
        }
        let answer = ask(&format!("Model for {}{hint}:", provider.name()))?;
        if answer.is_empty() {
            if default.is_some() {
                return Ok(suggestion.map(str::to_owned));
            }
            report(&format!("{} needs a model.", provider.name()));
        } else if answer == "n" || answer == "p" {
            if answer == "n" && end < models.len() {
                offset = end;
            } else if answer == "p" && offset > 0 {
                offset -= PAGE;
            } else {
                report("No more pages in that direction.");
            }
        } else if answer == "0" && !provider.needs_model() {
            return Ok(None);
        } else if answer.bytes().all(|b| b.is_ascii_digit()) {
            if let Ok(n) = answer.parse::<usize>()
                && (offset + 1..=end).contains(&n)
            {
                return Ok(Some(models[n - 1].clone()));
            }
            report("That number isn't listed. Type a model ID or choose a listed number.");
        } else {
            return Ok(Some(answer));
        }
    }
}

/// How this repository will run DiffNib, and the committed file it will use, if any.
fn choose_place(
    options: &Options,
    executable: &str,
    asking: bool,
) -> Result<(Vec<Change>, Option<PathBuf>)> {
    let repo = place::Repo::find()?;
    let config_hooks = git::has_config_hooks()?;
    report(&format!(
        "\nThis repository uses {}: {}",
        repo.kind,
        repo.path.display()
    ));
    if let Some(note) = &repo.note {
        report(&format!("Note: {note}."));
    }
    // A second hook of the repository's own would only find the message already written.
    let everywhere = git::get("global", "hook.diffnib.command")?.is_some();
    if everywhere && options.via.is_none() {
        report(
            "DiffNib already runs in all your repositories, so only the settings are saved here.",
        );
        return Ok((Vec::new(), None));
    }
    let file = repo.file_changes(executable);
    let via = match options.via {
        Some(via) => via,
        None => {
            // Setup run again keeps to the way chosen before.
            let configured = git::get("local", "hook.diffnib.command")?.is_some();
            let recommended = if file.is_ok() && ((repo.is_plain() && !configured) || !config_hooks)
            {
                Via::File
            } else {
                Via::Config
            };
            match &file {
                Err(reason) => {
                    report(&format!("Its hook file cannot be used: {reason:#}"));
                    recommended
                }
                Ok(_) if asking && config_hooks => {
                    let effect = if repo.shared {
                        "shared with everyone who has the repository; it runs only for people who opt in"
                    } else {
                        "only this clone"
                    };
                    let choices = [
                        format!("In {} ({effect})", repo.path.display()),
                        "In this clone's Git configuration (no hook file changes; needs Git 2.54 or \
                         newer in every program you commit from)"
                            .to_owned(),
                    ];
                    let default = usize::from(recommended == Via::Config);
                    match choose("Where should DiffNib go?", &choices, default)? {
                        0 => Via::File,
                        _ => Via::Config,
                    }
                }
                Ok(_) => recommended,
            }
        }
    };
    match via {
        Via::Config if config_hooks => Ok((place::config_changes("local", executable), None)),
        Via::Config if options.via.is_some() => {
            bail!("hooks in Git configuration need Git 2.54 or newer")
        }
        _ => {
            let mut changes = file?;
            // The file takes over from an earlier choice of Git's configuration.
            place::remove_config(&mut changes)?;
            Ok((changes, repo.shared.then_some(repo.path)))
        }
    }
}

fn choose_scope(options: &Options) -> Result<bool> {
    if options.global || options.repo {
        return Ok(options.global);
    }
    if options.yes {
        bail!("--yes needs --repo or --global");
    }
    if !git::in_work_tree() {
        report("You are not in a repository, so this sets up all of them.");
        return Ok(true);
    }
    let choices = [
        "Only this repository".to_owned(),
        "All repositories you commit to on this computer, now and later".to_owned(),
    ];
    Ok(choose("Where should DiffNib write commit messages?", &choices, 0)? == 1)
}

/// Only setup uses these preferences. Hooks and one-off generation still read diffnib.model.
fn preference(provider: Provider) -> &'static str {
    match provider {
        Provider::ClaudeCode => "diffnib.claude-code.lastModel",
        Provider::Codex => "diffnib.codex.lastModel",
        Provider::GrokBuild => "diffnib.grok-build.lastModel",
        Provider::Anthropic => "diffnib.anthropic.lastModel",
        Provider::Openai => "diffnib.openai.lastModel",
        Provider::GrokBuildApi | Provider::Cursor => "diffnib.grok-build-api.lastModel",
    }
}

fn settings(scope: &'static str, provider: Provider, model: Option<&str>) -> Result<Vec<Change>> {
    let mut changes = Vec::new();
    for (key, desired) in [
        ("diffnib.provider", Some(provider.name())),
        ("diffnib.model", model),
        (preference(provider), model),
    ] {
        if git::get(scope, key)?.as_deref() != desired {
            changes.push(match desired {
                Some(value) => Change::Set {
                    scope,
                    key,
                    value: value.into(),
                },
                None => Change::Unset { scope, key },
            });
        }
    }
    Ok(changes)
}

fn check_key(provider: Provider, asking: bool) -> Result<()> {
    let Some(api) = auth::ApiProvider::of(provider) else {
        return Ok(());
    };
    if api.in_environment() {
        report("\nThe API key comes from your environment.");
    } else if asking && confirm("\nSave an API key now? Answer n if one is saved already.")? {
        auth::run(auth::AuthCommand::Login {
            provider: api,
            stdin: false,
        })?;
    } else {
        report(&format!(
            "\nTo save an API key: diffnib auth login --provider {}",
            provider.name()
        ));
    }
    Ok(())
}

pub async fn run(options: &Options) -> Result<()> {
    if options
        .model
        .as_ref()
        .is_some_and(|model| model.trim().is_empty())
    {
        bail!("model cannot be empty");
    }
    let executable = hook::executable()?;
    let asking = !options.yes;
    let global = choose_scope(options)?;
    let scope = if global { "global" } else { "local" };
    if !global && !git::in_work_tree() {
        bail!("not in a repository with a work tree; change to one, or use --global");
    }

    let (mut changes, committed) = if !global {
        choose_place(options, &executable, asking)?
    } else if place::uses_directory()? {
        (place::directory_changes(&executable)?, None)
    } else {
        (place::config_changes(scope, &executable), None)
    };

    let read = |key| {
        if global {
            git::get("global", key)
        } else {
            git::effective(key)
        }
    };
    let before = read("diffnib.provider")?.and_then(|name| Provider::from_str(&name, false).ok());
    let provider = match options.provider {
        Some(provider) => provider,
        None => choose_provider(before, asking)?,
    };
    let same = before.unwrap_or(Provider::ClaudeCode).name() == provider.name();
    let current = if same {
        read("diffnib.model")?
    } else if asking {
        git::get(scope, preference(provider))?
    } else {
        None
    }
    .filter(|model| !model.trim().is_empty());
    let lookup = asking && !options.dry_run && options.model.is_none();
    let catalogue = if lookup {
        discover(provider).await?
    } else {
        Catalogue::default()
    };
    let model = match &options.model {
        Some(model) => Some(model.clone()),
        None if asking => {
            let inherited = if global {
                None
            } else {
                git::get("global", "diffnib.model")?
            };
            choose_model(
                provider,
                current.as_deref(),
                &catalogue.models,
                inherited.as_deref(),
            )?
        }
        None => current,
    };
    if model.is_none() && provider.needs_model() {
        bail!("{} needs --model", provider.name());
    }
    if !global && !git::enabled()? {
        changes.push(Change::Set {
            scope,
            key: "diffnib.enabled",
            value: "true".into(),
        });
    }
    changes.extend(settings(scope, provider, model.as_deref())?);

    report("\nDiffNib will:");
    for line in place::describe(&changes)? {
        report(&format!("  - {line}"));
    }
    if catalogue.pending_key.is_some() {
        report("  - save the API key in OS credential storage");
    } else if changes.is_empty() {
        report("  - change nothing; it is already set up this way");
    }
    let place = if global {
        "every repository you commit to"
    } else {
        "this repository"
    };
    report(&format!(
        "\nOn each commit in {place}, the staged changes and recent commit messages go to {}. Secrets are not removed.",
        provider.name()
    ));
    if options.dry_run {
        report("\nDry run: nothing was changed.");
        return Ok(());
    }
    if asking && !confirm("Go ahead?")? {
        report("Nothing was changed.");
        return Ok(());
    }
    if let Some((api, key)) = catalogue.pending_key {
        auth::save(api, &key)?;
    }
    for change in &changes {
        change
            .apply()
            .with_context(|| format!("setup stopped at: {}", change.describe()))?;
    }
    report("\nDiffNib is set up.");
    if !lookup || catalogue.models.is_empty() {
        check_key(provider, asking && !lookup)?;
    }
    if changes.iter().any(
        |change| matches!(change, Change::Write { path, .. } if path.ends_with("lefthook-local.yml")),
    ) {
        report("Now run lefthook install, and keep lefthook-local.yml out of your commits.");
    }
    if let Some(path) = committed {
        report(&format!(
            "Commit {} to share it. Other people turn it on for themselves with diffnib setup.",
            path.display()
        ));
        if !on_path("diffnib") {
            report(&format!(
                "Warning: that file finds diffnib by name, and it is not on your PATH. Add the directory of {executable}."
            ));
        }
    }
    if !global
        && model.is_none()
        && let Some(inherited) = git::effective("diffnib.model")?
    {
        report(&format!(
            "Your global settings give {} the model {inherited}; choose one with git config diffnib.model MODEL if that is wrong.",
            provider.name()
        ));
    }
    if global {
        report(
            "A repository's own diffnib settings win over these. To leave one out, run git config diffnib.enabled false in it.",
        );
        if place::uses_directory()? {
            report(
                "Repositories with their own core.hooksPath, as Husky sets, need diffnib setup --repo as well.",
            );
        }
    }
    report(&format!(
        "Stage something and run git commit without -m. To undo: diffnib uninstall{}",
        if global { " --global" } else { "" }
    ));
    Ok(())
}
