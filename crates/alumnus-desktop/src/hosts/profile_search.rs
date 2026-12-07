use std::collections::{BTreeMap, HashSet};

use alumnus_sync_protocol::{Document, group_ancestors};

pub(super) fn matches_profile_or_group(
    document: &Document,
    documents: &[Document],
    query: &str,
) -> bool {
    matches(document, query)
        || group_ancestors(documents, document.parent_group())
            .any(|group| matches_group(group, query))
}

pub(super) fn matches_group(document: &Document, query: &str) -> bool {
    matches!(document, Document::Group { name, .. } if name.to_lowercase().contains(query))
}

pub(super) fn matches(document: &Document, query: &str) -> bool {
    let Document::Profile {
        name,
        host,
        username,
        tags,
        ..
    } = document
    else {
        return false;
    };
    query.is_empty()
        || [name, host, username]
            .into_iter()
            .chain(tags)
            .any(|text| text.to_lowercase().contains(query))
}

pub(super) fn matches_tags(selected: &HashSet<String>, tags: &[String]) -> bool {
    if selected.is_empty() {
        return true;
    }
    let normalized: HashSet<_> = tags.iter().map(|tag| tag.to_lowercase()).collect();
    selected.is_subset(&normalized)
}

pub(super) fn tags<'a>(
    documents: impl IntoIterator<Item = &'a Document>,
) -> BTreeMap<String, &'a str> {
    let mut available = BTreeMap::new();
    for document in documents {
        if let Document::Profile { tags, .. } = document {
            for tag in tags {
                available.entry(tag.to_lowercase()).or_insert(tag.as_str());
            }
        }
    }
    available
}
