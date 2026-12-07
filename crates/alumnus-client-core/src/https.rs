use reqwest::{ClientBuilder, Response, redirect::Policy};

pub(crate) use alumnus_sync_protocol::valid_https_url as valid_url;

#[derive(Debug, thiserror::Error)]
pub enum ResponseError {
    #[error("The HTTP response exceeded its size limit")]
    TooLarge,
    #[error("Could not read the HTTP response")]
    Transport(#[source] reqwest::Error),
}

pub(crate) async fn read(mut response: Response, limit: usize) -> Result<Vec<u8>, ResponseError> {
    if response
        .content_length()
        .is_some_and(|length| length > limit as u64)
    {
        return Err(ResponseError::TooLarge);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| ResponseError::Transport(error.without_url()))?
    {
        if chunk.len() > limit - bytes.len() {
            return Err(ResponseError::TooLarge);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

pub(crate) fn restrict(builder: ClientBuilder) -> ClientBuilder {
    builder.https_only(true).redirect(Policy::none())
}
