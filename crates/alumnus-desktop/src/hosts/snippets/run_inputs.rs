use std::{collections::HashMap, rc::Rc};

use alumnus_client_core::snippet::SnippetTemplate;
use zeroize::Zeroizing;

use super::{Library, Uuid};

#[derive(Default)]
pub(super) struct RecentRunInputs(HashMap<(Library, Uuid), RunInputs>);

#[derive(Clone, Copy)]
pub(super) struct RunAttempt {
    key: (Library, Uuid),
    id: Uuid,
}

struct RunInputs {
    template: Rc<SnippetTemplate>,
    values: Zeroizing<Vec<String>>,
    attempt: Uuid,
    remaining_targets: usize,
}

impl RecentRunInputs {
    pub(super) fn values_for(
        &self,
        library: Library,
        snippet: Uuid,
        template: &SnippetTemplate,
    ) -> &[String] {
        self.0
            .get(&(library, snippet))
            .filter(|run| run.template.as_ref() == template)
            .map_or(&[], |run| run.values.as_slice())
    }

    pub(super) fn remember(
        &mut self,
        library: Library,
        snippet: Uuid,
        template: Rc<SnippetTemplate>,
        values: Vec<String>,
        target_count: usize,
    ) -> RunAttempt {
        let attempt = RunAttempt {
            key: (library, snippet),
            id: Uuid::new_v4(),
        };
        self.0.insert(
            attempt.key,
            RunInputs {
                template,
                values: Zeroizing::new(values),
                attempt: attempt.id,
                remaining_targets: target_count,
            },
        );
        attempt
    }

    pub(super) fn mark_target_succeeded(&mut self, attempt: RunAttempt, clear_on_success: bool) {
        if let Some(run) = self.0.get_mut(&attempt.key)
            && run.attempt == attempt.id
            && run.remaining_targets > 0
        {
            run.remaining_targets -= 1;
            if run.remaining_targets == 0 && clear_on_success {
                self.0.remove(&attempt.key);
            }
        }
    }

    pub(super) fn forget(&mut self, library: Library, snippet: Uuid) {
        self.0.remove(&(library, snippet));
    }

    pub(super) fn forget_connection(&mut self, connection: Uuid) {
        self.0
            .retain(|(library, _), _| library.connection() != Some(connection));
    }
}

#[cfg(test)]
mod tests {
    use alumnus_sync_protocol::{SnippetInput, SnippetInputEscape};

    use super::*;

    fn template(script: &str) -> Rc<SnippetTemplate> {
        let field = |name: &str| SnippetInput {
            name: name.into(),
            optional: true,
            default_value: "default".into(),
            escape: SnippetInputEscape::None,
        };
        Rc::new(SnippetTemplate::new(
            script.into(),
            &[field("name"), field("suffix")],
        ))
    }

    #[test]
    fn restores_the_last_submitted_values_for_the_same_snippet() {
        let mut inputs = RecentRunInputs::default();
        let id = Uuid::from_u128(1);
        let original = template("echo {{name}}{{suffix}}");
        inputs.remember(
            Library::Local,
            id,
            original.clone(),
            vec!["first".into(), "-old".into()],
            1,
        );
        let latest = vec!["second".into(), String::new()];
        inputs.remember(Library::Local, id, original.clone(), latest.clone(), 1);

        let reopened = template("echo {{name}}{{suffix}}");
        assert_eq!(inputs.values_for(Library::Local, id, &reopened), latest);
        assert!(
            inputs
                .values_for(Library::Local, id, &template("printf {{name}}{{suffix}}"))
                .is_empty()
        );
        assert!(
            inputs
                .values_for(Library::Local, Uuid::from_u128(2), &original)
                .is_empty()
        );
    }

    #[test]
    fn keeps_inputs_separate_by_library_and_forgets_them_on_sign_out() {
        let mut inputs = RecentRunInputs::default();
        let connection = Uuid::from_u128(1);
        let team = Library::Team(connection, Uuid::from_u128(2));
        let id = Uuid::from_u128(3);
        let template = template("echo {{name}}{{suffix}}");
        let personal = vec!["personal".into(), String::new()];
        let shared = vec!["shared".into(), String::new()];
        inputs.remember(Library::Local, id, template.clone(), personal.clone(), 1);
        inputs.remember(team, id, template.clone(), shared.clone(), 1);

        assert_eq!(inputs.values_for(team, id, &template), shared);
        inputs.forget_connection(connection);

        assert!(inputs.values_for(team, id, &template).is_empty());
        assert_eq!(inputs.values_for(Library::Local, id, &template), personal);
    }

    #[test]
    fn clears_inputs_only_when_every_target_in_the_current_attempt_succeeds() {
        let mut inputs = RecentRunInputs::default();
        let id = Uuid::from_u128(1);
        let template = template("echo {{name}}{{suffix}}");
        let previous = inputs.remember(
            Library::Local,
            id,
            template.clone(),
            vec!["previous".into(), String::new()],
            1,
        );
        let values = vec!["current".into(), String::new()];
        let current = inputs.remember(Library::Local, id, template.clone(), values.clone(), 2);

        inputs.mark_target_succeeded(previous, true);
        inputs.mark_target_succeeded(current, true);
        assert_eq!(inputs.values_for(Library::Local, id, &template), values);

        inputs.mark_target_succeeded(current, true);
        assert!(inputs.values_for(Library::Local, id, &template).is_empty());
    }

    #[test]
    fn keeps_successful_inputs_when_configured_until_the_user_clears_them() {
        let mut inputs = RecentRunInputs::default();
        let id = Uuid::from_u128(1);
        let template = template("echo {{name}}{{suffix}}");
        let values = vec!["again".into(), String::new()];
        let attempt = inputs.remember(Library::Local, id, template.clone(), values.clone(), 1);

        inputs.mark_target_succeeded(attempt, false);
        assert_eq!(inputs.values_for(Library::Local, id, &template), values);

        inputs.forget(Library::Local, id);
        assert!(inputs.values_for(Library::Local, id, &template).is_empty());
    }
}
