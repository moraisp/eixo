//! What a harness, or our bridge, asks the user: an approval, questions, or a secret.

use std::cell::Cell;
use std::collections::HashSet;

use serde_json::Value;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RequestOption {
    /// The decision, or the answer as the harness knows it.
    pub value: String,
    pub label: String,
    pub description: String,
    /// Shown while the option is selected, such as a mockup.
    pub preview: Option<String>,
    pub warning: Option<String>,
}

impl RequestOption {
    pub fn new(value: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            value: value.into(),
            label: label.into(),
            ..Default::default()
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UserInputQuestion {
    pub id: String,
    pub header: String,
    pub question: String,
    pub options: Vec<RequestOption>,
    pub multi_select: bool,
    pub allow_custom: bool,
    /// The fewest options that a multi-select answer needs.
    pub min_selections: usize,
    /// The answer to start from.
    pub initial: Option<String>,
}

/// What the user has done so far with a question that is not on screen.
#[derive(Debug, Clone, Default)]
pub struct QuestionDraft {
    selected: usize,
    checked: HashSet<usize>,
    text: String,
}

/// What the card shows about a command that wants a secret.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SecretPrompt {
    /// `tool`, `sudo`, `polkit`, or `program` for one that we cannot vouch for.
    pub from: String,
    pub argv: Vec<String>,
    pub program: Option<String>,
    pub goes_to: String,
    pub masked: bool,
    /// The last one was not accepted.
    pub again: bool,
    pub chain: Vec<String>,
    pub warnings: Vec<String>,
    pub script: Option<SecretScript>,
    /// The card shows the script in place of the command.
    pub shows_script: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SecretScript {
    pub path: String,
    pub text: String,
    pub truncated: bool,
}

/// The field of a secret. It is never printed, copied or saved, and is wiped when dropped.
#[derive(Default)]
pub struct SecretInput(String);

impl SecretInput {
    /// Room for the longest secret from the start: growing would leave copies behind.
    const CAPACITY: usize = 16 * 1024;

    pub fn push_str(&mut self, text: &str) {
        if self.0.capacity() == 0 {
            self.0.reserve_exact(Self::CAPACITY);
        }
        if self.0.len() + text.len() <= self.0.capacity() {
            self.0.push_str(text);
        }
    }

    pub fn pop(&mut self) {
        if let Some((at, _)) = self.0.char_indices().next_back() {
            self.wipe_from(at);
        }
    }

    pub fn clear(&mut self) {
        self.wipe_from(0);
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn wipe_from(&mut self, at: usize) {
        let mut bytes = std::mem::take(&mut self.0).into_bytes();
        overwrite(&mut bytes[at..]);
        bytes.truncate(at);
        self.0 = String::from_utf8(bytes).unwrap_or_default();
    }
}

fn overwrite(bytes: &mut [u8]) {
    for byte in bytes {
        // SAFETY: a valid reference. Volatile, or the compiler drops writes that nobody reads.
        unsafe { std::ptr::write_volatile(byte, 0) };
    }
}

/// Overwrites a text that held a secret before its memory is given back.
pub fn wipe(text: String) {
    overwrite(&mut text.into_bytes());
}

/// Overwrites the secret in an answer that has been sent.
pub fn wipe_secret(answer: &mut Value) {
    if let Some(Value::String(secret)) = answer.get_mut("secret") {
        wipe(std::mem::take(secret));
    }
}

impl Drop for SecretInput {
    fn drop(&mut self) {
        self.clear();
    }
}

impl Clone for SecretInput {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl std::fmt::Debug for SecretInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SecretInput(…)")
    }
}

/// An executor whose request is shown in the main session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestOrigin {
    pub session_id: String,
    pub worker_id: String,
}

#[derive(Debug, Clone, Default)]
pub struct PendingRequest {
    pub id: String,
    pub kind: String, // "permission" | "question" | "auth"
    pub title: String,
    pub prompt: String,
    /// Why the harness asks, or for a secret the agent's own words.
    pub reason: Option<String>,
    pub cwd: Option<String>,
    /// The harness asks although the mode allows it.
    pub safety_check: bool,
    pub options: Vec<RequestOption>,
    pub selected: usize,
    pub multi_select: bool,
    pub checked: HashSet<usize>,
    pub feedback: String,
    pub editing_feedback: bool,
    pub is_user_input: bool,
    pub questions: Vec<UserInputQuestion>,
    pub active_question: usize,
    pub answers: serde_json::Map<String, Value>,
    pub drafts: Vec<QuestionDraft>,
    /// All questions have an answer, and the user looks over them before they go out.
    pub reviewing: bool,
    pub secret: Option<SecretPrompt>,
    pub secret_input: SecretInput,
    /// First line shown of a text that is too long for the card, and the last it can go to.
    pub scroll: usize,
    pub max_scroll: Cell<usize>,
    /// The executor that asks, if it is not the session itself.
    pub asked_by: Option<RequestOrigin>,
}

/// What to do after the user confirmed a question.
#[derive(Debug, PartialEq, Eq)]
pub enum Confirmed {
    Stay,
    Send,
    Missing(String),
}

impl PendingRequest {
    /// Tells it apart from the requests of every other session.
    pub fn key(&self) -> String {
        let session = self.asked_by.as_ref().map_or("", |by| &by.session_id);
        format!("{session}/{}", self.id)
    }

    /// Tells what the card shows apart from whatever else it showed before.
    pub fn card_key(&self) -> String {
        format!("{}/{}/{}", self.key(), self.active_question, self.reviewing)
    }

    /// The row to type an answer of one's own, below the options.
    pub fn other_row(&self) -> Option<usize> {
        let question = self.questions.get(self.active_question)?;
        (self.is_user_input && (question.allow_custom || self.options.is_empty()))
            .then_some(self.options.len())
    }

    pub fn row_count(&self) -> usize {
        self.options.len() + usize::from(self.other_row().is_some())
    }

    /// Whether `other` puts nothing new to the user.
    pub fn asks_the_same(&self, other: &Self) -> bool {
        let secret = |r: &Self| {
            r.secret.clone().map(|secret| SecretPrompt {
                shows_script: false,
                ..secret
            })
        };
        let same_text = self.is_user_input
            || (&self.title, &self.prompt, &self.options)
                == (&other.title, &other.prompt, &other.options);
        same_text
            && self.questions == other.questions
            && (&self.kind, &self.reason, &self.cwd, self.safety_check)
                == (&other.kind, &other.reason, &other.cwd, other.safety_check)
            && secret(self) == secret(other)
    }

    pub fn toggle(&mut self, option: usize) {
        if !self.checked.remove(&option) {
            self.checked.insert(option);
        }
    }

    pub fn toggle_script(&mut self) {
        if let Some(secret) = self.secret.as_mut().filter(|s| s.script.is_some()) {
            secret.shows_script = !secret.shows_script;
            self.scroll = 0;
        }
    }

    pub fn scroll_by(&mut self, lines: isize) {
        let max = self.max_scroll.get();
        self.scroll = self.scroll.min(max).saturating_add_signed(lines).min(max);
    }

    fn keep_draft(&mut self) {
        self.drafts[self.active_question] = QuestionDraft {
            selected: self.selected,
            checked: std::mem::take(&mut self.checked),
            text: std::mem::take(&mut self.feedback),
        };
    }

    /// Shows a question as the user left it. `start_questions` must have run.
    pub fn open_question(&mut self, index: usize) {
        let Some(question) = self.questions.get(index) else {
            return;
        };
        self.title = question.header.clone();
        self.prompt = question.question.clone();
        self.options = question.options.clone();
        self.multi_select = question.multi_select;
        if !self.reviewing {
            self.keep_draft();
        }
        let draft = std::mem::take(&mut self.drafts[index]);
        self.reviewing = false;
        self.active_question = index;
        self.selected = draft.selected;
        self.checked = draft.checked;
        self.feedback = draft.text;
        // Where there is nothing to choose from, typing is all that is left.
        self.editing_feedback = self.options.is_empty();
        self.scroll = 0;
    }

    /// Fills in the first question and the answers that the harness starts from.
    pub fn start_questions(&mut self) {
        self.drafts = self
            .questions
            .iter()
            .map(|q| {
                let initial = q.initial.as_deref().unwrap_or_default();
                let at = |o: &RequestOption| o.value == initial || o.label == initial;
                let selected = q.options.iter().position(at);
                QuestionDraft {
                    selected: selected.unwrap_or(0),
                    checked: selected.filter(|_| q.multi_select).into_iter().collect(),
                    text: match selected {
                        None if q.allow_custom => initial.to_string(),
                        _ => String::new(),
                    },
                }
            })
            .collect();
        // Nothing is on screen yet that would have to be kept.
        self.reviewing = true;
        self.open_question(0);
    }

    /// Goes to the question left or right, or to the review once all have an answer.
    pub fn step_question(&mut self, forward: bool) {
        let count = self.questions.len();
        if count < 2 {
            return;
        }
        let at = if self.reviewing {
            count
        } else {
            self.active_question
        };
        let to = if forward {
            at + 1
        } else {
            at.saturating_sub(1)
        };
        if to < count {
            self.open_question(to);
        } else if self.answers.len() == count {
            self.review();
        }
    }

    pub fn review(&mut self) {
        if !self.reviewing {
            self.keep_draft();
            self.reviewing = true;
        }
        self.editing_feedback = false;
        self.scroll = 0;
    }

    /// Takes the answer on screen and goes on to what is still open.
    pub fn confirm_question(&mut self) -> Confirmed {
        if self.reviewing {
            return Confirmed::Send;
        }
        let on_other = Some(self.selected) == self.other_row();
        let has_text = !self.feedback.trim().is_empty();
        let picked_nothing = !self.multi_select || self.checked.is_empty();
        if on_other && !has_text && picked_nothing {
            self.editing_feedback = true;
            return Confirmed::Stay;
        }
        let value_at = |at: usize| Value::String(self.options[at].value.clone());
        let text = || Value::String(self.feedback.trim().to_string());
        let answer = if self.multi_select {
            let mut chosen: Vec<usize> = self.checked.iter().copied().collect();
            chosen.sort_unstable();
            if chosen.is_empty() && !has_text {
                chosen.push(self.selected);
            }
            let mut values: Vec<Value> = chosen.into_iter().map(value_at).collect();
            values.extend(has_text.then(text));
            let least = self.questions[self.active_question].min_selections;
            if values.len() < least {
                return Confirmed::Missing(format!("Choose at least {least}"));
            }
            Value::Array(values)
        } else if on_other {
            text()
        } else {
            value_at(self.selected)
        };
        let id = self.questions[self.active_question].id.clone();
        self.answers.insert(id, answer);
        if self.questions.len() == 1 {
            return Confirmed::Send;
        }
        let open =
            (0..self.questions.len()).find(|&i| !self.answers.contains_key(&self.questions[i].id));
        match open {
            Some(next) => self.open_question(next),
            None => self.review(),
        }
        Confirmed::Stay
    }

    /// The answer to a question in the words the user saw.
    pub fn answer_label(&self, question: &UserInputQuestion) -> Option<String> {
        let label = |value: &Value| {
            let value = value.as_str().unwrap_or_default();
            let option = question.options.iter().find(|o| o.value == value);
            option.map_or(value, |o| &o.label).to_string()
        };
        Some(match self.answers.get(&question.id)? {
            Value::Array(values) => values.iter().map(label).collect::<Vec<_>>().join(", "),
            value => label(value),
        })
    }
}
