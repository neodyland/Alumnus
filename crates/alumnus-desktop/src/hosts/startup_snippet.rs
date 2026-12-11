use alumnus_client_core::snippet::SnippetTemplate;
use alumnus_sync_protocol::EntityKind;
use gpui::{Context, Window};

use super::{
    Document, Hosts, Library, Uuid,
    snippets::{snippet_matches, snippet_name},
};
use crate::{sessions::StartupSnippet, tr};

impl Hosts {
    pub(super) fn refresh_startup_snippet(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.editor.as_ref() else {
            return;
        };
        let label = |id| {
            self.snippet_document(editor.library, id, EntityKind::Snippet)
                .map_or_else(
                    || self.text(tr!("startup_snippet_missing")),
                    |record| self.startup_snippet_label(editor.library, record),
                )
        };
        let picker = &editor.connection.startup_snippet_picker;
        let inherited = self
            .group_defaults(editor.library, editor.inheritance_parent())
            .startup_snippet;
        picker.set_display(
            editor
                .connection
                .startup_snippet
                .map(label)
                .unwrap_or_default(),
            window,
            cx,
        );
        picker.set_placeholder(
            inherited.map_or_else(
                || self.text(tr!("startup_snippet")),
                |id| self.text(tr!("inherited_setting_value", value = label(id))),
            ),
            window,
            cx,
        );
    }

    pub(super) fn startup_snippet_choices(
        &self,
        library: Library,
        query: &str,
    ) -> Vec<(Uuid, String)> {
        let mut choices: Vec<_> = self
            .library_documents(library)
            .iter()
            .filter_map(|record| {
                let Document::Snippet { id, .. } = record else {
                    return None;
                };
                let label = self.startup_snippet_label(library, record);
                (snippet_matches(record, query) || label.to_lowercase().contains(query))
                    .then_some((*id, label))
            })
            .collect();
        choices.sort_by_cached_key(|(_, label)| label.to_lowercase());
        choices
    }

    pub(super) fn startup_snippet(&self, library: Library, id: Uuid) -> Option<StartupSnippet> {
        let record @ Document::Snippet { script, inputs, .. } =
            self.snippet_document(library, id, EntityKind::Snippet)?
        else {
            return None;
        };
        record.validate().ok()?;
        Some(StartupSnippet {
            id,
            label: self.startup_snippet_label(library, record),
            template: SnippetTemplate::new(script.clone(), inputs),
        })
    }

    fn startup_snippet_label(&self, library: Library, record: &Document) -> String {
        let name = snippet_name(record);
        if let Document::Snippet {
            package_id: Some(id),
            ..
        } = record
            && let Some(Document::SnippetPackage { name: package, .. }) =
                self.snippet_document(library, *id, EntityKind::SnippetPackage)
        {
            self.text(tr!(
                "snippet_package_path",
                package = package.as_str(),
                snippet = name
            ))
        } else {
            name.to_owned()
        }
    }
}
