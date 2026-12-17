use hermes_core::models::ApprovalPrompt;
use hermes_core::HermesError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    Once,
    Session,
    Always,
    Deny,
}

impl Choice {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Once => "once",
            Self::Session => "session",
            Self::Always => "always",
            Self::Deny => "deny",
        }
    }

    fn resolved(self) -> &'static str {
        match self {
            Self::Once => "Allowed once",
            Self::Session => "Allowed for this session",
            Self::Always => "Always allowed",
            Self::Deny => "Rejected",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub id: String,
    pub generation: Option<i64>,
}

pub struct Approval {
    pub prompt: ApprovalPrompt,
    pub(super) resolution: Option<&'static str>,
    /// What the owner answered, for the settled row's glyph.
    pub(super) answer: Option<Choice>,
    pub(super) changed: Option<String>,
    pub(super) error: Option<String>,
    /// The answer pressed and on its way: a ring in its button until it settles.
    pub pressed: Option<Choice>,
    /// The whole command, past the four lines it folds after.
    pub full: bool,
}

impl Approval {
    pub fn new(prompt: ApprovalPrompt) -> Self {
        Self {
            prompt,
            resolution: None,
            answer: None,
            error: None,
            changed: None,
            pressed: None,
            full: false,
        }
    }

    pub fn target(&self) -> Target {
        Target {
            id: self.prompt.prompt_id.clone(),
            generation: self.prompt.execution_generation,
        }
    }

    pub fn replace(&mut self, prompt: ApprovalPrompt) {
        let changed = self.changed.take();
        *self = Self::new(prompt);
        self.changed = changed;
    }

    /// Still waiting for an answer.
    pub fn is_open(&self) -> bool {
        self.resolution.is_none()
    }

    pub fn can_answer(&self, choice: Choice) -> bool {
        self.resolution.is_none()
            && self
                .prompt
                .choices
                .iter()
                .any(|offered| offered == choice.as_str())
    }

    pub fn press(&mut self, choice: Choice) {
        self.changed = None;
        self.error = None;
        self.pressed = Some(choice);
    }

    /// Answered somewhere else (another app, the gateway timing out).
    pub fn settle(&mut self) {
        self.resolution.get_or_insert("Answered elsewhere");
        self.error = None;
        self.pressed = None;
    }

    pub fn answered(
        &mut self,
        target: &Target,
        choice: Choice,
        result: Result<String, HermesError>,
    ) {
        if self.prompt.prompt_id != target.id {
            return;
        }
        // A late completion must never clear a newer press or retry the old choice.
        if let Err(HermesError::StalePrompt { message }) = &result {
            self.changed = Some(message.clone());
        }
        if self.prompt.execution_generation != target.generation {
            return;
        }
        match result {
            Ok(status) if status == "resolved" => {
                self.resolution = Some(choice.resolved());
                self.answer = Some(choice);
                self.error = None;
            }
            Ok(status) if status == "already_resolved" => self.settle(),
            Ok(status) if self.resolution.is_none() => {
                self.error = Some(format!("Gateway returned approval status: {status}"));
            }
            Err(HermesError::StalePrompt { .. }) => self.error = None,
            Err(error) if self.resolution.is_none() => self.error = Some(error.to_string()),
            _ => {}
        }
        self.pressed = None;
    }
}

#[test]
fn replacement_reenables_the_row_and_a_stale_completion_cannot_answer_it() {
    let mut row = Approval::new(ApprovalPrompt {
        prompt_id: "p".into(),
        execution_generation: Some(1),
        command: "ls".into(),
        description: String::new(),
        choices: vec!["once".into()],
        replayed: false,
    });
    let old = row.target();
    row.press(Choice::Once);
    row.replace(ApprovalPrompt {
        execution_generation: Some(2),
        command: "rm".into(),
        ..row.prompt.clone()
    });
    assert_eq!(row.prompt.command, "rm");
    assert_eq!(row.target().generation, Some(2));
    assert!(row.pressed.is_none() && row.can_answer(Choice::Once));
    let message = "This request changed. Review it again.";
    row.answered(
        &old,
        Choice::Once,
        Err(HermesError::StalePrompt {
            message: message.into(),
        }),
    );
    assert_eq!(row.changed.as_deref(), Some(message));
    assert!(row.error.is_none());
    row.press(Choice::Once);
    row.answered(&old, Choice::Once, Ok("resolved".into()));
    assert_eq!(row.pressed, Some(Choice::Once));
    assert!(row.is_open());
}
