use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::{InvalidField, MAX_SNIPPET_BYTES, is_false};

pub const MAX_SNIPPET_INPUTS: usize = 16;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct SnippetInput {
    pub name: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub optional: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub default_value: String,
    #[serde(default, skip_serializing_if = "SnippetInputEscape::is_default")]
    pub escape: SnippetInputEscape,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SnippetInputEscape {
    #[default]
    Posix,
    #[serde(rename = "powershell")]
    PowerShell,
    None,
}

impl SnippetInputEscape {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

impl SnippetInput {
    pub fn valid_name(name: &str) -> bool {
        !name.is_empty()
            && name.len() <= 64
            && name
                .chars()
                .all(|ch| ch.is_alphanumeric() || matches!(ch, '_' | '-'))
    }

    pub fn valid_value(value: &str) -> bool {
        value.len() <= MAX_SNIPPET_BYTES && !value.chars().any(char::is_control)
    }
}

pub(super) fn validate_inputs(inputs: &[SnippetInput]) -> Result<(), InvalidField> {
    let mut names = HashSet::new();
    if inputs.len() > MAX_SNIPPET_INPUTS
        || inputs.iter().any(|input| {
            !SnippetInput::valid_name(&input.name)
                || !names.insert(&input.name)
                || !SnippetInput::valid_value(&input.default_value)
        })
        || inputs
            .iter()
            .map(|input| input.default_value.len())
            .sum::<usize>()
            > MAX_SNIPPET_BYTES
    {
        return Err(InvalidField::SnippetInputs);
    }
    Ok(())
}
