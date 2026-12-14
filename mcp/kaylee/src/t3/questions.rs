//! Questions that an agent asks and waits on.

use rmcp::schemars::{self, JsonSchema};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::client::CHANGED;
use crate::{Refusal, Result, refuse};

/// As T3 gives it.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Asked {
    id: String,
    question: String,
    options: Vec<AskedOption>,
    #[serde(default)]
    multi_select: bool,
    allow_custom_answer: Option<bool>,
    required: Option<bool>,
}

#[derive(Deserialize)]
struct AskedOption {
    label: String,
    #[serde(default)]
    description: String,
    /// What the agent gets, if that is not the label.
    value: Option<String>,
}

/// For the caller.
#[derive(Serialize)]
pub struct Question {
    question_id: String,
    question: String,
    options: Vec<Choice>,
    can_choose_several: bool,
    can_use_own_words: bool,
    can_be_skipped: bool,
}

#[derive(Serialize)]
struct Choice {
    label: String,
    description: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct Answer {
    /// question_id from kaylee_t3_get_thread
    question_id: String,
    /// Labels of the chosen options, or one answer in the owner's own words
    pub answer: Vec<String>,
}

pub fn parse(answer: &Value) -> Result<Vec<Asked>> {
    match Vec::<Asked>::deserialize(&answer["questions"]) {
        Ok(asked) if !asked.is_empty() => Ok(asked),
        _ => refuse(CHANGED),
    }
}

impl Asked {
    pub fn text(&self) -> String {
        self.question.clone()
    }

    fn own_words(&self) -> bool {
        self.allow_custom_answer != Some(false)
    }

    /// What T3 takes as the answer to this question.
    fn answer(&self, given: &[String]) -> Result<Value> {
        let given: Vec<_> = given.iter().map(|text| text.trim()).filter(|text| !text.is_empty()).collect();
        let option = |text: &&str| self.options.iter().find(|option| option.label.eq_ignore_ascii_case(text));
        let chosen: Option<Vec<_>> = given.iter().map(option).collect();
        let values = chosen.map(|all| all.into_iter().map(|one| one.value.as_ref().unwrap_or(&one.label)).collect());
        let values: Option<Vec<_>> = values;
        match (given[..].len(), values) {
            (0, _) => self.refuse("needs an answer"),
            (1.., Some(values)) if self.multi_select => Ok(values.into_iter().cloned().collect()),
            (1, Some(values)) => Ok(values[0].clone().into()),
            (1, None) if self.own_words() => Ok(given[0].into()),
            (_, Some(_)) => self.refuse("takes only one answer"),
            (_, None) => self.refuse("has no such option"),
        }
    }

    fn refuse<T>(&self, why: &str) -> Result<T> {
        let labels: Vec<_> = self.options.iter().map(|option| format!("{:?}", option.label)).collect();
        let options = if labels.is_empty() { String::new() } else { format!(". Its options: {}", labels.join(", ")) };
        refuse(format!("nothing was sent: the question {:?} {why}{options}", self.id))
    }
}

impl From<Asked> for Question {
    fn from(asked: Asked) -> Self {
        Question {
            can_use_own_words: asked.own_words(),
            can_choose_several: asked.multi_select,
            can_be_skipped: asked.required == Some(false),
            question_id: asked.id,
            question: asked.question,
            options: asked
                .options
                .into_iter()
                .map(|option| Choice { label: option.label, description: option.description })
                .collect(),
        }
    }
}

/// T3's `answers`, from either a message, for a single question, or answers by question.
pub fn answers(asked: &[Asked], message: Option<&str>, given: &[Answer]) -> Result<Value> {
    let mut answers = Map::new();
    if let Some(message) = message {
        let [only] = asked else {
            let ids: Vec<_> = asked.iter().map(|one| format!("{:?}", one.id)).collect();
            return refuse(format!(
                "nothing was sent: the thread asks several questions. Use answers instead of message, for {}",
                ids.join(", ")
            ));
        };
        answers.insert(only.id.clone(), only.answer(&[message.into()])?);
    }
    for one in given {
        let Some(question) = asked.iter().find(|known| known.id == one.question_id) else {
            return refuse("nothing was sent: the thread does not ask that now; see kaylee_t3_get_thread");
        };
        if answers.insert(one.question_id.clone(), question.answer(&one.answer)?).is_some() {
            return Err(Refusal(format!("nothing was sent: there are two answers for {:?}", one.question_id)));
        }
    }
    if let Some(open) = asked.iter().find(|one| one.required != Some(false) && !answers.contains_key(&one.id)) {
        return open.refuse("needs an answer");
    }
    Ok(answers.into())
}
