//! Which provider, model and effort a new thread gets.

use rmcp::schemars::{self, JsonSchema};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::client::{CHANGED, Site, Tool};
use crate::{Refusal, Result, refuse};

const DEFAULT_PROVIDER: &str = "claudeAgent";
/// What the providers call their effort setting. A model can have more than one of these, and the first counts.
const EFFORT: [&str; 6] = ["effort", "reasoningEffort", "thought_level", "reasoning", "variant", "thinking"];
/// The permission mode that Kaylee asks for herself.
pub const AUTO: &str = "auto";

/// What the caller wants. Anything left out gets a default.
#[derive(Default, Deserialize, JsonSchema)]
pub struct Wanted {
    /// A provider from kaylee_t3_list_models; claudeAgent if left out
    provider: Option<String>,
    /// A model id of that provider; the owner's default if left out. Needed with any other provider
    model: Option<String>,
    /// An effort level of that model; the model's own default if left out
    effort: Option<String>,
}

pub struct Chosen {
    /// T3's `modelSelection`.
    pub selection: Value,
    /// The model's own level, if it has any.
    pub default_effort: Option<String>,
    provider: Provider,
}

#[derive(Serialize)]
pub struct Models {
    #[serde(skip_serializing_if = "Option::is_none")]
    machine: Option<String>,
    default_provider: &'static str,
    default_model: String,
    providers: Vec<ProviderModels>,
}

#[derive(Serialize)]
struct ProviderModels {
    provider: String,
    name: Option<String>,
    /// Without it, kaylee_t3_start_thread starts in a new worktree, and worktree=false and threads outside a project
    /// are refused.
    has_auto_mode: bool,
    models: Vec<ModelEfforts>,
    /// More models that T3 does not list. They work too, by their exact id.
    unlisted_models: u64,
}

#[derive(Serialize)]
struct ModelEfforts {
    model: String,
    name: Option<String>,
    efforts: Vec<String>,
    default_effort: Option<String>,
}

#[derive(Deserialize)]
struct Capabilities {
    providers: Vec<Provider>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Provider {
    provider_instance_id: String,
    display_name: Option<String>,
    models: Vec<Model>,
    #[serde(default)]
    omitted_models: u64,
    /// Not there if T3 does not know.
    runtime_modes: Option<Vec<String>>,
    /// False if the provider is switched off, not installed or not signed in.
    can_run_child_task: bool,
}

#[derive(Clone, Deserialize)]
struct Model {
    id: String,
    label: Option<String>,
    #[serde(default)]
    options: Vec<ModelOption>,
}

#[derive(Clone, Deserialize)]
struct ModelOption {
    id: String,
    values: Vec<Value>,
    default: Option<Value>,
}

impl Provider {
    fn has_auto(&self) -> bool {
        self.runtime_modes.as_ref().is_none_or(|modes| modes.iter().any(|mode| mode == AUTO))
    }

    fn model(&self, id: &str) -> Option<&Model> {
        self.models.iter().find(|model| model.id.eq_ignore_ascii_case(id))
    }
}

impl Model {
    fn effort(&self) -> Option<&ModelOption> {
        // Some have only a switch by one of these names, which has no levels.
        let option = |id: &&str| self.options.iter().find(|option| option.id == *id && !option.levels().is_empty());
        EFFORT.iter().find_map(option)
    }
}

impl ModelOption {
    fn levels(&self) -> Vec<String> {
        self.values.iter().filter_map(|value| Some(value.as_str()?.to_owned())).collect()
    }
}

impl Chosen {
    pub fn has_auto(&self) -> bool {
        self.provider.has_auto()
    }

    pub fn provider(&self) -> &str {
        &self.provider.provider_instance_id
    }

    /// T3 would refuse it too, but without saying what to do instead.
    pub fn need_auto(&self) -> Result<()> {
        if self.has_auto() {
            return Ok(());
        }
        refuse(format!(
            "{} has no Auto permission mode, which a thread without its own worktree needs. Use another provider, or \
             for a project kaylee_t3_start_thread without worktree=false: it then starts in a new worktree",
            self.provider()
        ))
    }
}

/// The effort in T3's `modelSelection`, if one is set.
pub fn effort(selection: &Value) -> Option<String> {
    let options = selection["options"].as_array()?;
    let value = |id: &&str| options.iter().find(|option| option["id"] == **id)?["value"].as_str();
    EFFORT.iter().find_map(value).map(Into::into)
}

pub async fn list(t3: &Site<'_>, default_model: &str) -> Result<Models> {
    let providers = providers(t3, None).await?.into_iter().map(|provider| ProviderModels {
        has_auto_mode: provider.has_auto(),
        provider: provider.provider_instance_id,
        name: provider.display_name,
        unlisted_models: provider.omitted_models,
        models: provider
            .models
            .into_iter()
            .map(|model| ModelEfforts {
                efforts: model.effort().map(ModelOption::levels).unwrap_or_default(),
                default_effort: default_effort(&model),
                model: model.id,
                name: model.label,
            })
            .collect(),
    });
    Ok(Models {
        machine: t3.name(),
        default_provider: DEFAULT_PROVIDER,
        default_model: default_model.into(),
        providers: providers.collect(),
    })
}

/// Everything unknown is refused, with what there is instead.
pub async fn choose(t3: &Site<'_>, wanted: &Wanted, default_model: &str) -> Result<Chosen> {
    let given =
        |value: &Option<String>| value.as_deref().map(str::trim).filter(|text| !text.is_empty()).map(String::from);
    let name = given(&wanted.provider).unwrap_or(DEFAULT_PROVIDER.into());
    let provider = find(providers(t3, None).await?, &name)?;
    let name = provider.provider_instance_id.clone();

    let models = || names(provider.models.iter().map(|model| model.id.as_str()));
    let wanted_model = match given(&wanted.model) {
        Some(model) => model,
        None if name == DEFAULT_PROVIDER => default_model.into(),
        None => return refuse(format!("choose a model for {name} too. It has: {}", models())),
    };
    let model = match provider.model(&wanted_model) {
        Some(model) => model.clone(),
        // T3 lists only some models, unless it is asked for one.
        None => {
            let matches = providers(t3, Some(&wanted_model)).await?;
            let same = matches.into_iter().find(|known| known.provider_instance_id == name);
            let model = same.and_then(|known| known.models.into_iter().find(|model| model.id == wanted_model));
            model.ok_or_else(|| {
                Refusal(format!(
                    "{name} has no model with the id {wanted_model:?}. It has: {}. kaylee_t3_list_models shows all \
                     providers",
                    models()
                ))
            })?
        }
    };

    let mut selection = json!({ "instanceId": name, "model": model.id });
    if let Some(wanted_effort) = given(&wanted.effort) {
        let Some(option) = model.effort() else {
            return refuse(format!("{} has no effort levels; leave effort out", model.id));
        };
        let levels = option.levels();
        let Some(level) = levels.iter().find(|level| level.eq_ignore_ascii_case(&wanted_effort)) else {
            let levels = names(levels.iter().map(String::as_str));
            return refuse(format!("{} has no effort level {wanted_effort:?}. It has: {levels}", model.id));
        };
        selection["options"] = json!([{ "id": option.id, "value": level }]);
    }
    Ok(Chosen { selection, default_effort: default_effort(&model), provider })
}

fn default_effort(model: &Model) -> Option<String> {
    model.effort()?.default.as_ref()?.as_str().map(Into::into)
}

fn find(mut providers: Vec<Provider>, name: &str) -> Result<Provider> {
    match providers.iter().position(|known| known.provider_instance_id.eq_ignore_ascii_case(name)) {
        Some(at) => Ok(providers.swap_remove(at)),
        None => {
            let known = names(providers.iter().map(|known| known.provider_instance_id.as_str()));
            refuse(format!("T3 has no provider {name:?} that can be used now. It has: {known}"))
        }
    }
}

/// Only those that can start a thread now. `search` gives the models that match it, also unlisted ones.
async fn providers(t3: &Site<'_>, search: Option<&str>) -> Result<Vec<Provider>> {
    let arguments = match search {
        Some(model) if model.chars().count() > 200 => return refuse("that is not a model id"),
        Some(model) => json!({ "search": model }),
        None => json!({}),
    };
    let answer = t3.read(Tool::Capabilities, arguments).await?;
    let all: Capabilities = serde_json::from_value(answer).map_err(|_| Refusal(CHANGED.into()))?;
    Ok(all.providers.into_iter().filter(|provider| provider.can_run_child_task).collect())
}

fn names<'a>(all: impl Iterator<Item = &'a str>) -> String {
    let all: Vec<_> = all.collect();
    if all.is_empty() { "none".into() } else { all.join(", ") }
}
