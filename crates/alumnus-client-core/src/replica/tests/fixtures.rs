use super::*;

pub(super) async fn storage_replica(records: Vec<Change>) -> (Store, Replica) {
    let store = Store::connect(sqlx::sqlite::SqliteConnectOptions::new().in_memory(true))
        .await
        .unwrap();
    let replica = Replica::new(
        store.clone(),
        SyncApi::new("https://example.test").unwrap(),
        Account {
            issuer: "https://identity.example.test".into(),
            subject: "alice".into(),
        },
    );
    replica
        .update(|state| {
            state.replace_snapshot(snapshot(Uuid::new_v4(), records));
            Ok(())
        })
        .await
        .unwrap();
    (store, replica)
}

pub(super) fn between(source: Mutation, destination: Mutation) -> RecordMove {
    let (
        Mutation::Put { document: source },
        Mutation::Put {
            document: destination,
        },
    ) = (source, destination)
    else {
        unreachable!()
    };
    RecordMove {
        source: *source,
        destination: *destination,
    }
}

pub(super) fn group(id: Uuid, name: &str) -> Mutation {
    Mutation::put(Document::Group {
        id,
        name: name.into(),
        parent_id: None,
        settings: Default::default(),
    })
}

pub(super) fn profile(id: Uuid, group_id: Uuid) -> Mutation {
    Mutation::put(Document::Profile {
        id,
        group_id: Some(group_id),
        name: "Example".into(),
        host: "example.test".into(),
        port: Some(22),
        username: "developer".into(),
        backspace: None,
        terminal: Default::default(),
        proxy: None,
        tags: Vec::new(),
        jump_hosts: None,
        use_host_defaults: false,
        use_host_credentials: false,
        prefer_group_credentials: false,
    })
}

pub(super) fn snapshot(generation: Uuid, records: Vec<Change>) -> Snapshot {
    Snapshot {
        cursor: "test-cursor".into(),
        generation,
        records,
    }
}
