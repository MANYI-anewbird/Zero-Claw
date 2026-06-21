//! Minimal `setup` — get a working model, then hand off to the setup assistant.
//!
//! Setup asks only what has no sensible default: pick a provider, enter the key
//! (skipped for local/keyless), pick a model. Everything else — the agent's
//! name, personality, autonomy — is handled conversationally by the
//! [`super::setup_assistant`], which setup launches once a model is configured.
//!
//! Fresh-install choices land on an editable review screen; nothing is written
//! until you choose *Apply*, and every prompt is Esc-to-back-out.

use std::io::IsTerminal;
use std::time::Duration;

use anyhow::Result;
use dialoguer::{FuzzySelect, Input, Password, Select};

use zeroclaw_config::presets::{ModelProviderChoice, SelectorChoice};
use zeroclaw_config::schema::Config;
use zeroclaw_runtime::quickstart::model_catalog;

use super::execute::Outcome;
use super::theme::prompt_theme;
use std::collections::HashMap;

/// Bound on the model-catalog lookup so a slow/offline fetch never stalls setup.
const CATALOG_TIMEOUT: Duration = Duration::from_secs(6);

/// Run minimal setup, then launch the setup assistant.
pub async fn run(config: &mut Config) -> Result<Outcome> {
    if !std::io::stdin().is_terminal() || !std::io::stderr().is_terminal() {
        println!(
            "{}",
            crate::t(
                "cli-onboard-setup-needs-tty",
                "Setup is interactive — run `zeroclaw onboard` in a terminal (or `zeroclaw quickstart`).",
            )
        );
        return Ok(plain());
    }

    // Reuse an already-usable provider if there is one; otherwise collect one.
    let model_provider = if let Some((reference, model)) = first_usable_provider(config) {
        println!(
            "{}",
            crate::ta(
                "cli-onboard-setup-existing",
                &[("provider", &reference), ("model", &model)],
                "Using your configured provider {$provider} (model {$model}).",
            )
        );
        SelectorChoice::Existing(reference)
    } else {
        match collect_fresh().await? {
            Some(mp) => mp,
            None => return Ok(skipped()),
        }
    };

    super::setup_assistant::run(config, model_provider).await
}

/// Fresh-install collection: a small step machine that walks
/// provider → key → model with backtracking (Esc at a step returns to the
/// previous one instead of aborting the whole flow), then converges on the
/// editable review loop. Testers hit a dead end after a bad key paste: the
/// linear forward path had no way back to the key step, so Esc dumped them out
/// of setup entirely. Each step now reports [`Nav`] so back-stepping is cheap.
async fn collect_fresh() -> Result<Option<SelectorChoice<ModelProviderChoice>>> {
    let mut provider_type = String::new();
    let mut local = false;
    let mut key: Option<String> = None;
    let mut model = String::new();

    let mut step = Step::Provider;
    loop {
        step = match step {
            Step::Provider => match pick_provider()? {
                Nav::Advance((pt, lo)) => {
                    provider_type = pt;
                    local = lo;
                    if local {
                        key = None;
                    }
                    Step::after_provider(local)
                }
                // Nowhere to back up to from the first step, so Esc cancels.
                Nav::Back => return Ok(None),
            },
            Step::Key => match prompt_key(&provider_type)? {
                Nav::Advance(k) => {
                    key = Some(k);
                    Step::Model
                }
                Nav::Back => Step::Provider,
            },
            Step::Model => match pick_model(&provider_type).await? {
                Nav::Advance(m) => {
                    model = m;
                    Step::Review
                }
                // Back from model returns to key (or provider for local families).
                Nav::Back => Step::back_from_model(local),
            },
            Step::Review => break,
        };
    }

    loop {
        print_review(&provider_type, local, key.as_deref(), &model);
        match review_action(local)? {
            ReviewAction::Apply => {
                let mut fields = HashMap::new();
                if let Some(k) = key.as_ref().filter(|k| !k.trim().is_empty()) {
                    fields.insert("api_key".to_string(), k.clone());
                }
                return Ok(Some(SelectorChoice::Fresh(ModelProviderChoice {
                    provider_type,
                    alias: "default".to_string(),
                    model,
                    fields,
                })));
            }
            ReviewAction::Cancel => return Ok(None),
            ReviewAction::Provider => {
                if let Nav::Advance((pt, lo)) = pick_provider()? {
                    provider_type = pt;
                    local = lo;
                    key = if local {
                        None
                    } else {
                        match prompt_key(&provider_type)? {
                            Nav::Advance(k) => Some(k),
                            Nav::Back => key,
                        }
                    };
                    if let Nav::Advance(m) = pick_model(&provider_type).await? {
                        model = m;
                    }
                }
            }
            ReviewAction::Key => {
                if let Nav::Advance(k) = prompt_key(&provider_type)? {
                    key = Some(k);
                }
            }
            ReviewAction::Model => {
                if let Nav::Advance(m) = pick_model(&provider_type).await? {
                    model = m;
                }
            }
        }
    }
}

/// One stage of the fresh-collection step machine.
#[derive(Debug, PartialEq, Eq)]
enum Step {
    Provider,
    Key,
    Model,
    Review,
}

impl Step {
    /// Where the key step lands after a provider pick: a keyless local family
    /// skips straight to the model step.
    fn after_provider(local: bool) -> Step {
        if local { Step::Model } else { Step::Key }
    }

    /// Where a Back from the model step lands: the key step for keyed families,
    /// or the provider step for keyless local ones (which never saw a key step).
    fn back_from_model(local: bool) -> Step {
        if local { Step::Provider } else { Step::Key }
    }
}

/// A step's outcome: move forward with a value, or step back. Esc is always
/// "back" here; explicit cancel happens from the review menu, and an Esc at the
/// first step (provider) is treated as cancel by the caller.
enum Nav<T> {
    Advance(T),
    Back,
}

/// One review action chosen from the menu.
enum ReviewAction {
    Apply,
    Provider,
    Key,
    Model,
    Cancel,
}

/// Render the editable summary.
fn print_review(provider: &str, local: bool, key: Option<&str>, model: &str) {
    println!("{}", crate::t("cli-onboard-setup-review-header", "Review:"));
    review_line(
        "cli-onboard-setup-review-provider",
        "provider  {$v}",
        provider,
    );
    if !local {
        let status = if key.is_some_and(|k| !k.trim().is_empty()) {
            crate::t("cli-onboard-setup-key-set", "(set)")
        } else {
            crate::t("cli-onboard-setup-key-unset", "(not set)")
        };
        review_line("cli-onboard-setup-review-key", "key       {$v}", &status);
    }
    review_line("cli-onboard-setup-review-model", "model     {$v}", model);
}

/// Print one indented `label  value` review row.
fn review_line(key: &str, fallback: &str, value: &str) {
    println!("  {}", crate::ta(key, &[("v", value)], fallback));
}

/// The review menu. Esc → [`ReviewAction::Cancel`].
fn review_action(local: bool) -> Result<ReviewAction> {
    let mut actions = vec![ReviewAction::Apply];
    let mut labels = vec![crate::t(
        "cli-onboard-setup-action-apply",
        "Apply — start the agent builder",
    )];
    actions.push(ReviewAction::Provider);
    labels.push(crate::t(
        "cli-onboard-setup-action-provider",
        "Change provider",
    ));
    if !local {
        actions.push(ReviewAction::Key);
        labels.push(crate::t("cli-onboard-setup-action-key", "Change API key"));
    }
    actions.push(ReviewAction::Model);
    labels.push(crate::t("cli-onboard-setup-action-model", "Change model"));
    actions.push(ReviewAction::Cancel);
    labels.push(crate::t("cli-onboard-setup-action-cancel", "Cancel"));

    let pick = Select::with_theme(prompt_theme())
        .with_prompt(crate::t("cli-onboard-setup-action-prompt", "What next?"))
        .items(&labels)
        .default(0)
        .interact_opt()?;
    Ok(match pick {
        Some(i) => actions.into_iter().nth(i).unwrap_or(ReviewAction::Cancel),
        None => ReviewAction::Cancel,
    })
}

/// First configured provider that could run (has a model and either a key or is
/// a local/keyless family), as `("<family>.<alias>", model)`.
fn first_usable_provider(config: &Config) -> Option<(String, String)> {
    config
        .providers
        .models
        .iter_entries()
        .find_map(|(family, alias, entry)| {
            let model = entry
                .model
                .as_deref()
                .map(str::trim)
                .filter(|m| !m.is_empty())?;
            let has_key = entry
                .api_key
                .as_deref()
                .map(|k| !k.trim().is_empty())
                .unwrap_or(false);
            if has_key || is_local_family(family) {
                Some((format!("{family}.{alias}"), model.to_string()))
            } else {
                None
            }
        })
}

/// Whether a provider family runs locally (no API key needed).
fn is_local_family(family: &str) -> bool {
    zeroclaw_providers::list_model_providers()
        .iter()
        .find(|p| p.name == family)
        .is_some_and(|p| p.local)
}

/// Provider picker. Esc reports [`Nav::Back`] (the caller treats it as cancel
/// since the provider step is first).
fn pick_provider() -> Result<Nav<(String, bool)>> {
    let providers = zeroclaw_providers::list_model_providers();
    let labels: Vec<String> = providers
        .iter()
        .map(|p| {
            if p.local {
                crate::ta(
                    "cli-onboard-setup-provider-local",
                    &[("name", p.display_name)],
                    "{$name} (local — no key)",
                )
            } else {
                p.display_name.to_string()
            }
        })
        .collect();
    let Some(i) = FuzzySelect::with_theme(prompt_theme())
        .with_prompt(crate::t(
            "cli-onboard-setup-provider-prompt",
            "Choose a model provider",
        ))
        .items(&labels)
        .default(0)
        .max_length(12)
        .interact_opt()?
    else {
        return Ok(Nav::Back);
    };
    Ok(Nav::Advance((
        providers[i].name.to_string(),
        providers[i].local,
    )))
}

/// Masked API-key prompt. Esc reports [`Nav::Back`]; an empty entry advances as
/// `Some("")` so a deliberately keyless entry still moves forward.
fn prompt_key(provider: &str) -> Result<Nav<String>> {
    println!(
        "{}",
        console::style(crate::t(
            "cli-onboard-setup-back-hint",
            "Press Esc to go back a step."
        ))
        .dim()
    );
    match Password::with_theme(prompt_theme())
        .with_prompt(crate::ta(
            "cli-onboard-setup-key-prompt",
            &[("provider", provider)],
            "API key for {$provider}",
        ))
        .allow_empty_password(true)
        .interact()
    {
        Ok(key) => Ok(Nav::Advance(key)),
        Err(_) => Ok(Nav::Back),
    }
}

/// Model picker. Offers the provider's catalog (default = newest via the
/// chat-rank sort); falls back to free-text when no catalog is available. Esc
/// (catalog) or an empty free-text submit reports [`Nav::Back`].
async fn pick_model(provider: &str) -> Result<Nav<String>> {
    let ids = match tokio::time::timeout(CATALOG_TIMEOUT, model_catalog(provider)).await {
        Ok((ids, _, _)) => {
            zeroclaw_providers::catalog::sort_model_catalog_for_chat(provider, ids.clone())
                .unwrap_or(ids)
        }
        Err(_) => Vec::new(),
    };

    if ids.is_empty() {
        println!(
            "{}",
            console::style(crate::t(
                "cli-onboard-setup-model-back-hint",
                "Press Esc to go back, or leave blank to go back a step.",
            ))
            .dim()
        );
        let model: String = Input::with_theme(prompt_theme())
            .with_prompt(crate::t("cli-onboard-setup-model-input", "Model id"))
            .allow_empty(true)
            .interact_text()?;
        // No catalog means no Esc affordance from a Select; an empty submit is
        // the back signal so a free-text step is still escapable.
        if model.trim().is_empty() {
            return Ok(Nav::Back);
        }
        return Ok(Nav::Advance(model));
    }

    println!(
        "{}",
        console::style(crate::t(
            "cli-onboard-setup-back-hint",
            "Press Esc to go back a step."
        ))
        .dim()
    );
    let Some(i) = FuzzySelect::with_theme(prompt_theme())
        .with_prompt(crate::t("cli-onboard-setup-model-prompt", "Choose a model"))
        .items(&ids)
        .default(0)
        .max_length(12)
        .interact_opt()?
    else {
        return Ok(Nav::Back);
    };
    Ok(Nav::Advance(ids[i].clone()))
}

fn plain() -> Outcome {
    Outcome {
        applied: false,
        exit_loop: false,
    }
}

fn skipped() -> Outcome {
    println!("{}", crate::t("cli-onboard-skipped", "Skipped."));
    plain()
}

#[cfg(test)]
mod tests {
    use super::Step;

    #[test]
    fn keyed_provider_walks_through_key_step() {
        assert_eq!(Step::after_provider(false), Step::Key);
        assert_eq!(Step::back_from_model(false), Step::Key);
    }

    #[test]
    fn keyless_local_provider_skips_key_step_both_directions() {
        assert_eq!(Step::after_provider(true), Step::Model);
        assert_eq!(Step::back_from_model(true), Step::Provider);
    }
}
