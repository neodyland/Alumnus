use super::*;

#[tokio::test]
async fn rejects_out_of_scope_documents_and_non_advancing_revisions() {
    let (_, replica) = storage_replica(Vec::new()).await;
    let group = |name: &str, revision| Change {
        revision,
        mutation: Mutation::put(Document::Group {
            id: Uuid::new_v4(),
            name: name.into(),
            parent_id: None,
            settings: Default::default(),
        }),
    };
    assert!(matches!(
        replica
            .decode_and_validate(&mut [group("", 1)], &mut 0)
            .await,
        Err(Error::InvalidDocument(_))
    ));
    assert!(matches!(
        replica
            .decode_and_validate(&mut [group("Group", 2), group("Other", 2)], &mut 0)
            .await,
        Err(Error::InvalidResponse)
    ));
    let mut credential = [Change {
        revision: 1,
        mutation: Mutation::Delete {
            key: EntityKey {
                kind: EntityKind::Credential,
                id: Uuid::new_v4(),
            },
        },
    }];
    assert!(matches!(
        replica.decode_and_validate(&mut credential, &mut 0).await,
        Err(Error::InvalidResponse)
    ));
    replica
        .credentials()
        .decode_and_validate(&mut credential, &mut 0)
        .await
        .unwrap();
}
