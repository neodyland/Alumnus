use super::*;
use russh_sftp::protocol::{FileAttributes, OpenFlags};

pub const MAX_READ: usize = 256 * 1024;
const MAX_STREAM: usize = 512 * 1024;

#[derive(Clone)]
pub enum Operation {
    Exec(String),
    List(String),
    Read {
        path: String,
        offset: u64,
        limit: usize,
    },
}

pub enum Output {
    Exec {
        stdout: Vec<u8>,
        stderr: Vec<u8>,
        exit_code: Option<u32>,
        truncated: bool,
    },
    List(Vec<sftp::Entry>),
    Read(Vec<u8>),
}

pub(super) async fn run(
    mut channel: Channel<client::Msg>,
    operation: Operation,
    fingerprint: &str,
    events: &mpsc::Sender<Event>,
) -> Result<Output, Error> {
    match operation {
        Operation::Exec(command) => {
            channel.exec(true, command).await?;
            let mut accepted = false;
            let mut stdout = Vec::new();
            let mut stderr = Vec::new();
            let mut exit_code = None;
            let mut truncated = false;
            while let Some(message) = channel.wait().await {
                match message {
                    ChannelMsg::Success => {
                        accepted = true;
                        // No stdin is available for a non-interactive tool call.
                        channel.eof().await?;
                    }
                    ChannelMsg::Failure => return Err(Error::TerminalRequestFailed),
                    ChannelMsg::ExitStatus { exit_status } => exit_code = Some(exit_status),
                    ChannelMsg::Data { data } => truncated |= append(&mut stdout, &data),
                    ChannelMsg::ExtendedData { data, .. } => {
                        truncated |= append(&mut stderr, &data)
                    }
                    ChannelMsg::Close => break,
                    _ => {}
                }
            }
            if !accepted {
                return Err(Error::TerminalRequestFailed);
            }
            Ok(Output::Exec {
                stdout,
                stderr,
                exit_code,
                truncated,
            })
        }
        Operation::List(path) => {
            let remote = open_sftp(channel, fingerprint.to_owned(), events).await?;
            sftp::Location::Remote(Arc::new(remote), path)
                .list()
                .await
                .map(Output::List)
                .map_err(|_| Error::SftpUnavailable)
        }
        Operation::Read {
            path,
            offset,
            limit,
        } => {
            if !(1..=MAX_READ).contains(&limit) || offset.checked_add(limit as u64).is_none() {
                return Err(Error::SftpUnavailable);
            }
            let remote = open_sftp(channel, fingerprint.to_owned(), events).await?;
            let mut file = remote
                .wire
                .file(&path, OpenFlags::READ, FileAttributes::empty())
                .await
                .map_err(|_| Error::SftpUnavailable)?;
            file.seek(offset);
            let mut data = vec![0; limit];
            let mut filled = 0;
            while filled < limit {
                let count = file
                    .read(&mut data[filled..])
                    .await
                    .map_err(|_| Error::SftpUnavailable)?;
                if count == 0 {
                    break;
                }
                filled += count;
            }
            file.close().await.map_err(|_| Error::SftpUnavailable)?;
            data.truncate(filled);
            Ok(Output::Read(data))
        }
    }
}

fn append(output: &mut Vec<u8>, bytes: &[u8]) -> bool {
    let count = bytes.len().min(MAX_STREAM - output.len());
    output.extend_from_slice(&bytes[..count]);
    count < bytes.len()
}

#[test]
fn output_is_bounded_even_as_the_channel_continues_to_drain() {
    let mut bytes = vec![0; MAX_STREAM - 1];
    assert!(append(&mut bytes, &[1, 2]));
    assert!(append(&mut bytes, &[3]));
    assert_eq!(bytes.len(), MAX_STREAM);
    assert_eq!(bytes.last(), Some(&1));
}
