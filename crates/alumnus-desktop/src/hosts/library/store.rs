use alumnus_client_core::store::Store;
use alumnus_sync_protocol::Document;

#[derive(Default)]
pub(in crate::hosts) struct LibraryStore {
    pub(in crate::hosts) database: Option<Store>,
    pub(in crate::hosts) local: Vec<Document>,
}
