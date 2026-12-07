use std::{collections::HashSet, fmt};

use serde::{Deserialize, Serialize};

use crate::InvalidField;

pub const MAX_ENVIRONMENT_VARIABLES: usize = 32;
const MAX_ENVIRONMENT_NAME_BYTES: usize = 128;
const MAX_ENVIRONMENT_BYTES: usize = 4 * 1024;

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EnvironmentVariable {
    pub name: String,
    pub value: String,
}

impl fmt::Debug for EnvironmentVariable {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("EnvironmentVariable")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

pub fn validate_environment(variables: &[EnvironmentVariable]) -> Result<(), InvalidField> {
    if variables.len() > MAX_ENVIRONMENT_VARIABLES {
        return Err(InvalidField::Environment);
    }

    let mut bytes = 0;
    let mut names = HashSet::with_capacity(variables.len());
    for variable in variables {
        let name = variable.name.as_bytes();
        let valid_name = matches!(name.first(), Some(b'A'..=b'Z' | b'a'..=b'z' | b'_'))
            && name.len() <= MAX_ENVIRONMENT_NAME_BYTES
            && name
                .iter()
                .all(|&byte| byte.is_ascii_alphanumeric() || byte == b'_');
        if !valid_name
            || !names.insert(variable.name.as_str())
            || variable.value.chars().any(char::is_control)
        {
            return Err(InvalidField::Environment);
        }
        bytes += variable.name.len() + variable.value.len();
        if bytes > MAX_ENVIRONMENT_BYTES {
            return Err(InvalidField::Environment);
        }
    }
    Ok(())
}
