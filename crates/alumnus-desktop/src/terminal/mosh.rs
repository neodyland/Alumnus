use std::{
    env,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use alumnus_client_core::ssh::{self, Command, Event, mosh};
use tokio::{runtime::Handle, time};

use super::{
    local::Event as PtyEvent,
    local_pty::{self, PtyCommand},
};

pub(crate) fn launcher() -> Result<mosh::Launch, mosh::Error> {
    let path = executable().ok_or(mosh::Error::ClientMissing)?;
    Ok(Arc::new(move |session| {
        Box::pin(run(path.clone(), session))
    }))
}

fn executable() -> Option<PathBuf> {
    let paths = env::var_os("PATH")?;
    let filename = if cfg!(windows) {
        "mosh-client.exe"
    } else {
        "mosh-client"
    };
    env::split_paths(&paths)
        .filter(|directory| directory.is_absolute())
        .map(|directory| directory.join(filename))
        .find(|path| is_executable(path))
}

fn is_executable(path: &Path) -> bool {
    let Ok(metadata) = path.metadata() else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    metadata.is_file()
}

async fn run(path: PathBuf, session: mosh::ClientSession) -> Result<Option<u32>, ssh::Error> {
    let mosh::ClientSession {
        endpoint,
        host_fingerprint,
        rejected_environment,
        size,
        mut commands,
        events,
        cancel,
    } = session;
    let mut command = PtyCommand::new(path);
    let ip = match endpoint.address {
        SocketAddr::V6(address) if address.scope_id() != 0 => {
            format!("{}%{}", address.ip(), address.scope_id())
        }
        address => address.ip().to_canonical().to_string(),
    };
    command.arg(ip);
    command.arg(endpoint.address.port().to_string());
    command.env("MOSH_KEY", endpoint.key.as_str());
    // Use the standard escape so closing a tab can tell the remote session to exit.
    command.env_remove("MOSH_ESCAPE_KEY");
    let (writer, mut output, _child) = local_pty::spawn_command(&Handle::current(), command, size);

    let input = async {
        while let Some(command) = commands.recv().await {
            if writer.send(command).await.is_err() {
                std::future::pending::<()>().await;
            }
        }
    };
    let receive = async {
        let mut startup = Some((host_fingerprint, rejected_environment));
        while let Some(event) = output.recv().await {
            match event {
                PtyEvent::Disconnected => return Err(mosh::Error::ClientFailed.into()),
                PtyEvent::Started => {
                    if let Some((host_fingerprint, rejected_environment)) = startup.take() {
                        events
                            .send(Event::Connected { host_fingerprint })
                            .await
                            .map_err(|_| ssh::Error::Cancelled)?;
                        if !rejected_environment.is_empty() {
                            events
                                .send(Event::EnvironmentRejected(rejected_environment))
                                .await
                                .map_err(|_| ssh::Error::Cancelled)?;
                        }
                    }
                }
                PtyEvent::Output(bytes) => {
                    events
                        .send(Event::Output(bytes))
                        .await
                        .map_err(|_| ssh::Error::Cancelled)?;
                }
                PtyEvent::Exited(result) => {
                    let status = result.map_err(|_| mosh::Error::ClientFailed)?;
                    return if status.success() {
                        Ok(Some(status.exit_code()))
                    } else {
                        Err(mosh::Error::ClientExited(status.exit_code()).into())
                    };
                }
            }
        }
        Err(mosh::Error::ClientFailed.into())
    };
    let result = tokio::select! {
        result = receive => Some(result),
        () = input => None,
        _ = cancel.cancelled() => None,
        _ = events.closed() => None,
    };
    if let Some(result) = result {
        return result;
    }
    let _ = time::timeout(Duration::from_millis(750), async {
        if writer.send(Command::Input(b"\x1e.".to_vec())).await.is_ok() {
            while let Some(event) = output.recv().await {
                if matches!(event, PtyEvent::Exited(_)) {
                    break;
                }
            }
        }
    })
    .await;
    Ok(None)
}
