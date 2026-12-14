use std::{borrow::Cow, ops::Range};

use alumnus_sync_protocol::{MAX_SNIPPET_BYTES, SnippetInput, SnippetInputEscape};

use crate::ssh::posix_shell_quote;

#[derive(Eq, PartialEq)]
pub struct SnippetTemplate {
    script: String,
    inputs: Vec<SnippetInput>,
    slots: Vec<(Range<usize>, usize)>,
}

#[derive(Debug, Eq, PartialEq)]
pub enum SnippetExpansionError {
    MissingInput(usize),
    InvalidInput(usize),
    InvalidScript,
}

impl SnippetTemplate {
    pub fn new(script: String, inputs: &[SnippetInput]) -> Self {
        let mut referenced: Vec<SnippetInput> = Vec::new();
        let mut slots = Vec::new();
        if !inputs.is_empty() {
            for (start, _) in script.match_indices("{{") {
                let name_start = start + 2;
                let Some(close) = script[name_start..].find("}}") else {
                    break;
                };
                let name_end = name_start + close;
                let name = &script[name_start..name_end];
                if !SnippetInput::valid_name(name) {
                    continue;
                }
                // Existing scripts can contain brace expressions for other tools.
                let Some(input) = inputs.iter().find(|input| input.name == name) else {
                    continue;
                };
                let index = referenced
                    .iter()
                    .position(|input| input.name == name)
                    .unwrap_or_else(|| {
                        referenced.push(input.clone());
                        referenced.len() - 1
                    });
                slots.push((start..name_end + 2, index));
            }
        }
        Self {
            script,
            inputs: referenced,
            slots,
        }
    }

    pub fn inputs(&self) -> &[SnippetInput] {
        &self.inputs
    }

    pub fn expand(&self, values: &[String]) -> Result<String, SnippetExpansionError> {
        use SnippetExpansionError::*;

        if self.inputs.len() != values.len() {
            return Err(InvalidScript);
        }
        let mut arguments = Vec::with_capacity(values.len());
        for (index, (input, value)) in self.inputs.iter().zip(values).enumerate() {
            if !input.optional && value.trim().is_empty() {
                return Err(MissingInput(index));
            }
            if !SnippetInput::valid_value(value) {
                return Err(InvalidInput(index));
            }
            let argument = match (input.escape, value.is_empty()) {
                (_, true) | (SnippetInputEscape::None, _) => Cow::Borrowed(value.as_str()),
                (SnippetInputEscape::Posix, false) => Cow::Owned(posix_shell_quote(value)),
                (SnippetInputEscape::PowerShell, false) => Cow::Owned(quote_powershell(value)),
            };
            arguments.push(argument);
        }

        let mut expanded = String::with_capacity(self.script.len());
        let mut cursor = 0;
        for (range, index) in &self.slots {
            let literal = &self.script[cursor..range.start];
            let value = &arguments[*index];
            if expanded.len() + literal.len() + value.len() > MAX_SNIPPET_BYTES {
                return Err(InvalidScript);
            }
            expanded.push_str(literal);
            expanded.push_str(value);
            cursor = range.end;
        }
        expanded.push_str(&self.script[cursor..]);
        if expanded.len() > MAX_SNIPPET_BYTES || expanded.trim().is_empty() {
            return Err(InvalidScript);
        }
        Ok(expanded)
    }

    pub fn into_script(self) -> String {
        self.script
    }
}

fn quote_powershell(value: &str) -> String {
    let mut result = String::with_capacity(value.len() + 2);
    result.push('\'');
    for ch in value.chars() {
        if matches!(ch, '\'' | '\u{2018}' | '\u{2019}' | '\u{201a}' | '\u{201b}') {
            result.push(ch);
        }
        result.push(ch);
    }
    result.push('\'');
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snippets_expand_repeated_fields_once_without_changing_other_brace_expressions() {
        let field = |name: &str, optional: bool, default_value: &str| SnippetInput {
            name: name.into(),
            optional,
            default_value: default_value.into(),
            escape: SnippetInputEscape::None,
        };
        let template = SnippetTemplate::new(
            "echo '配備 {{環境}}{{suffix}} {{環境}} {{.Name}}'".into(),
            &[
                field("suffix", true, "-canary"),
                field("環境", false, "staging"),
                field("unused", false, ""),
            ],
        );
        assert_eq!(
            template.inputs(),
            &[
                field("環境", false, "staging"),
                field("suffix", true, "-canary")
            ],
        );
        assert_eq!(
            template
                .expand(&["{{suffix}}".into(), String::new()])
                .unwrap(),
            "echo '配備 {{suffix}} {{suffix}} {{.Name}}'",
        );
        assert_eq!(
            template.expand(&["  ".into(), "-canary".into()]),
            Err(SnippetExpansionError::MissingInput(0)),
        );
        assert_eq!(
            template.expand(&["staging".into(), "\n".into()]),
            Err(SnippetExpansionError::InvalidInput(1)),
        );
        assert_eq!(
            template.expand(&["x".repeat(MAX_SNIPPET_BYTES), String::new()]),
            Err(SnippetExpansionError::InvalidScript),
        );
    }

    #[test]
    fn escapes_values_for_the_configured_shell_and_omits_empty_optional_fields() {
        let field = |name: &str, escape| SnippetInput {
            name: name.into(),
            optional: true,
            default_value: String::new(),
            escape,
        };
        let template = SnippetTemplate::new(
            "echo {{posix}} {{powershell}} {{raw}}X{{omitted}}".into(),
            &[
                field("posix", SnippetInputEscape::default()),
                field("powershell", SnippetInputEscape::PowerShell),
                field("raw", SnippetInputEscape::None),
                field("omitted", SnippetInputEscape::Posix),
            ],
        );
        let value = "a'b $value; ’";
        assert_eq!(
            template
                .expand(&[value.into(), value.into(), value.into(), String::new()])
                .unwrap(),
            "echo 'a'\\''b $value; ’' 'a''b $value; ’’' a'b $value; ’X",
        );
    }

    #[test]
    fn snippets_without_configured_fields_keep_brace_expressions() {
        let script = "echo '{{name}}'";
        let template = SnippetTemplate::new(script.into(), &[]);
        assert!(template.inputs().is_empty());
        assert_eq!(template.expand(&[]).unwrap(), script);
    }
}
