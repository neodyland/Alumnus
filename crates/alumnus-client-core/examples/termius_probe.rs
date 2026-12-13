//! Reads a Termius database and prints only record counts, never record contents.
//! Usage: `TERMIUS_DB=<dir> TERMIUS_KEY=<key> cargo run -p alumnus-client-core --example termius_probe`

use std::path::PathBuf;

use alumnus_client_core::{host_import, termius};

fn main() {
    let dir = std::env::var_os("TERMIUS_DB")
        .map(PathBuf::from)
        .or_else(termius::locate)
        .expect("set TERMIUS_DB");
    let key = std::env::var("TERMIUS_KEY")
        .ok()
        .and_then(|key| termius::parse_key(&key))
        .expect("set TERMIUS_KEY to the base64 or hex local key");
    let export = match termius::read(&dir, &key) {
        Ok(export) => export,
        Err(error) => {
            eprintln!("read failed: {error}");
            std::process::exit(1);
        }
    };
    let count = |test: &dyn Fn(&termius::Host) -> bool| {
        export.hosts.iter().filter(|host| test(host)).count()
    };
    println!("hosts {}", export.hosts.len());
    println!("groups {}", export.groups.len());
    println!("keys {}", export.keys.len());
    println!("snippets {}", export.snippets.len());
    println!(
        "keys Alumnus can read {}",
        export
            .keys
            .iter()
            .filter(|key| {
                let passphrase = Some(key.passphrase.as_str()).filter(|value| !value.is_empty());
                alumnus_client_core::keys::describe(&key.private_key, passphrase).is_ok()
            })
            .count()
    );
    println!(
        "hosts with password {}",
        count(&|host| !host.password.is_empty())
    );
    println!("hosts with key {}", count(&|host| host.key.is_some()));
    println!(
        "hosts with username {}",
        count(&|host| !host.username.is_empty())
    );
    println!(
        "hosts with non-default port {}",
        count(&|host| host.port != 22)
    );
    println!("skipped {:?}", export.skipped);
    let plan = match termius::plan(export) {
        Ok((plan, _)) => plan,
        Err(error) => {
            eprintln!("plan failed: {error}");
            std::process::exit(1);
        }
    };
    let credentials = |test: &dyn Fn(&host_import::Credential) -> bool| {
        plan.credentials
            .iter()
            .filter(|credential| test(credential))
            .count()
    };
    println!(
        "plan hosts {} groups {} snippets {} skipped {} credentials {} (password {}, key {})",
        plan.preview.hosts,
        plan.preview.groups(),
        plan.preview.snippets,
        plan.preview.skipped,
        plan.credentials.len(),
        credentials(&|credential| credential.password.is_some()),
        credentials(&|credential| credential.key.is_some()),
    );
}
