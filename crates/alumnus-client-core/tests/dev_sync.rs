use alumnus_client_core::sync_api::{Error, SyncApi};

// Run separately from the library tests because the restriction lasts for the process.
#[test]
fn development_sync_is_pinned_to_the_configured_base_url() {
    let dev = "https://localhost:9443/dev";
    let other = "https://sync.example.test";
    assert!(SyncApi::new(other).is_ok());
    assert!(SyncApi::restrict_to_server("http://localhost:8443").is_err());
    SyncApi::restrict_to_server(dev).unwrap();
    assert!(SyncApi::restrict_to_server(other).is_err());
    let api = SyncApi::new("https://LOCALHOST:9443/dev/").unwrap();
    assert_eq!(Some(api.server()), SyncApi::restricted_server());
    for server in [
        other,
        "https://localhost:8443/dev",
        "https://localhost:9443/",
        "https://localhost:9443/dev/other",
        "https://localhost:9443/dev?other",
        "http://localhost:9443/dev",
    ] {
        assert!(matches!(SyncApi::new(server), Err(Error::InvalidServer)));
    }
}
