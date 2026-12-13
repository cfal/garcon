use std::io;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};

pub fn create_executor_secret() -> io::Result<String> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|error| io::Error::other(error.to_string()))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}
