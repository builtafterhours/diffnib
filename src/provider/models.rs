//! Read provider catalogues during guided setup. Never send a generation request.
use super::{cli_program, client, json_response, run_cli};
use crate::{Provider, auth::ApiProvider};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{collections::HashSet, time::Duration};
use tokio::process::Command;

const TIMEOUT: Duration = Duration::from_secs(8);

/// Keep only single-line IDs suitable for display and for passing as a model argument.
/// Never print a CLI banner, an HTTP error body or an unrecognised row.
fn ids(values: impl IntoIterator<Item = String>) -> Result<Vec<String>> {
    let mut models = Vec::new();
    let mut seen = HashSet::new();
    for id in values {
        if id.len() <= 256
            && id.starts_with(|c: char| c.is_ascii_alphanumeric())
            && id.bytes().all(|b| b.is_ascii_graphic())
            && id != "default"
            && seen.insert(id.clone())
        {
            models.push(id);
        }
    }
    ensure!(!models.is_empty(), "no selectable models returned");
    Ok(models)
}

fn rows(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

pub async fn cli(provider: Provider) -> Result<Vec<String>> {
    let (name, args, input): (&str, &[&str], &str) = match provider {
        // Claude Code's SDK handshake returns the same aliases as the interactive picker.
        // End stdin after initialisation, without ever submitting a user turn.
        Provider::ClaudeCode => (
            "claude",
            &[
                "--print",
                "--input-format",
                "stream-json",
                "--output-format",
                "stream-json",
                "--verbose",
                "--tools",
                "",
                "--strict-mcp-config",
                "--mcp-config",
                r#"{"mcpServers":{}}"#,
                "--no-session-persistence",
                "--safe-mode",
            ],
            concat!(
                r#"{"type":"control_request","request_id":"diffnib","request":{"subtype":"initialize"}}"#,
                "\n"
            ),
        ),
        Provider::Codex => ("codex", &["debug", "models"], ""),
        Provider::GrokBuild => ("grok", &["models"], ""),
        _ => unreachable!("API providers use the models endpoint"),
    };
    let mut command = Command::new(cli_program(provider, name)?);
    command.args(args).env("NO_COLOR", "1");
    let output = run_cli(provider, TIMEOUT, command, input).await?;
    match provider {
        Provider::ClaudeCode => {
            let response = output
                .lines()
                .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                .find(|event| {
                    event["type"] == "control_response"
                        && event["response"]["request_id"] == "diffnib"
                        && event["response"]["subtype"] == "success"
                })
                .unwrap_or_default();
            ids(rows(&response["response"]["response"]["models"])
                .filter_map(|m| Some(m["value"].as_str()?.to_owned())))
        }
        Provider::Codex => {
            let catalog: Value = serde_json::from_str(&output)?;
            ids(rows(&catalog["models"])
                .filter(|m| m["visibility"] == "list")
                .filter_map(|m| Some(m["slug"].as_str()?.to_owned())))
        }
        Provider::GrokBuild => ids(output
            .lines()
            .skip_while(|line| line.trim() != "Available models:")
            .skip(1)
            .filter_map(|line| {
                let line = line.trim();
                let id = line
                    .strip_prefix("- ")
                    .or_else(|| line.strip_prefix("* "))?;
                Some(id.strip_suffix(" (default)").unwrap_or(id).to_owned())
            })),
        _ => unreachable!(),
    }
}

fn request(provider: ApiProvider, key: &str) -> Result<reqwest::RequestBuilder> {
    let client = client(TIMEOUT)?;
    Ok(match provider {
        ApiProvider::Anthropic => client
            .get("https://api.anthropic.com/v1/models?limit=1000")
            .header("x-api-key", key)
            .header("anthropic-version", "2023-06-01"),
        ApiProvider::Openai => client
            .get("https://api.openai.com/v1/models")
            .bearer_auth(key),
        ApiProvider::GrokBuildApi | ApiProvider::Cursor => client
            .get("https://api.cursor.com/v1/models")
            .basic_auth(key, Some("")),
    })
}

pub async fn api(provider: ApiProvider, key: &str) -> Result<Vec<String>> {
    let catalog = json_response(request(provider, key)?).await?;
    api_models(provider, &catalog)
}

fn api_models(provider: ApiProvider, catalog: &Value) -> Result<Vec<String>> {
    match provider {
        ApiProvider::GrokBuildApi | ApiProvider::Cursor => {
            let mut models = Vec::new();
            for model in rows(&catalog["items"]) {
                let Some(id) = model["id"].as_str() else {
                    continue;
                };
                models.push(id.to_owned());
                for variant in rows(&model["variants"]) {
                    if variant["isMaxMode"] == true {
                        continue;
                    }
                    let params = rows(&variant["params"])
                        .map(|p| {
                            let key = p["id"].as_str()?;
                            let value = p["value"].as_str()?;
                            (component(key) && component(value)).then(|| format!("{key}={value}"))
                        })
                        .collect::<Option<Vec<_>>>();
                    if let Some(params) = params.filter(|params| !params.is_empty()) {
                        models.push(format!("{id}[{}]", params.join(",")));
                    }
                }
            }
            ids(models)
        }
        ApiProvider::Anthropic | ApiProvider::Openai => {
            let models = rows(&catalog["data"]).filter_map(|m| m["id"].as_str());
            ids(models
                .filter(|id| {
                    // The OpenAI catalogue includes non-text products and has no endpoint filter.
                    !matches!(provider, ApiProvider::Openai)
                        || ![
                            "embedding",
                            "audio",
                            "realtime",
                            "transcribe",
                            "whisper",
                            "tts",
                            "moderation",
                            "image",
                            "dall-e",
                            "sora",
                        ]
                        .iter()
                        .any(|part| id.contains(part))
                })
                .map(str::to_owned))
        }
    }
}

fn component(text: &str) -> bool {
    !text.is_empty() && !text.contains(['[', ']', '=', ','])
}

/// A Cloud Agents variant is one complete parameter set, never a mix of different variants.
pub(super) fn cloud_selection(model: &str) -> Value {
    if let Some((id, params)) = model.strip_suffix(']').and_then(|m| m.split_once('['))
        && component(id)
        && let Some(params) = params
            .split(',')
            .map(|pair| {
                let (key, value) = pair.split_once('=')?;
                (component(key) && component(value)).then(|| json!({"id":key, "value":value}))
            })
            .collect::<Option<Vec<_>>>()
    {
        return json!({"id": id, "params": params});
    }
    json!({"id": model})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_requests_use_the_selected_service_and_have_no_prompt() {
        for (provider, host, header, value) in [
            (
                ApiProvider::Openai,
                "api.openai.com",
                "authorization",
                "Bearer test",
            ),
            (
                ApiProvider::Anthropic,
                "api.anthropic.com",
                "x-api-key",
                "test",
            ),
            (
                ApiProvider::GrokBuildApi,
                "api.cursor.com",
                "authorization",
                "Basic dGVzdDo=",
            ),
            (
                ApiProvider::Cursor,
                "api.cursor.com",
                "authorization",
                "Basic dGVzdDo=",
            ),
        ] {
            let request = request(provider, "test").unwrap().build().unwrap();
            assert_eq!(request.method(), reqwest::Method::GET);
            assert_eq!(request.url().scheme(), "https");
            assert_eq!(request.url().host_str(), Some(host));
            assert_eq!(request.url().path(), "/v1/models");
            assert_eq!(request.headers()[header], value);
            assert!(request.body().is_none());
        }
    }

    #[test]
    fn cloud_choices_preserve_whole_variants_and_omit_max_mode() {
        // Cloud Agents List Models uses items, and several variants can share a display name.
        let catalogue = json!({"items": [
            {"id":"composer-2","variants":[
                {"displayName":"Composer 2","params":[{"id":"fast","value":"true"}]},
                {"displayName":"Composer 2","params":[{"id":"fast","value":"false"}]},
                {"isMaxMode":true,"params":[{"id":"context","value":"long"}]},
                {"params":[{"id":"fast","value":"true"},{"id":"effort"}]}
            ]},
            {"id":"example","variants":[{"params":[{"id":"effort","value":"high"},{"id":"fast","value":"false"}]}]}
        ]});
        for provider in [ApiProvider::GrokBuildApi, ApiProvider::Cursor] {
            let choices = api_models(provider, &catalogue).unwrap();
            assert_eq!(
                choices,
                [
                    "composer-2",
                    "composer-2[fast=true]",
                    "composer-2[fast=false]",
                    "example",
                    "example[effort=high,fast=false]"
                ]
            );
        }
        assert_eq!(
            cloud_selection("composer-2[fast=false]"),
            json!({"id":"composer-2", "params":[{"id":"fast","value":"false"}]})
        );
        assert_eq!(
            cloud_selection("example[effort=high,fast=false]"),
            json!({"id":"example", "params":[{"id":"effort","value":"high"},{"id":"fast","value":"false"}]})
        );
        assert_eq!(cloud_selection("composer-2"), json!({"id":"composer-2"}));
    }

    #[test]
    fn api_choices_use_safe_unique_ids_and_skip_non_text_models() {
        let openai = json!({"data":[{"id":"gpt-example"},{"id":"text-embedding-3-small"},
            {"id":"gpt-example"},{"id":"bad\nline"},{"id":"--flag"},{"id":"gpt-image-1"}]});
        assert_eq!(
            api_models(ApiProvider::Openai, &openai).unwrap(),
            ["gpt-example"]
        );
        let anthropic =
            json!({"data":[{"display_name":"Claude Haiku","id":"claude-haiku-example"}]});
        assert_eq!(
            api_models(ApiProvider::Anthropic, &anthropic).unwrap(),
            ["claude-haiku-example"]
        );
        assert!(api_models(ApiProvider::Anthropic, &json!({"data":[]})).is_err());
    }
}
