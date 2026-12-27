use std::fmt;

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE};
use serde_json::json;

pub struct RegistryAuth {
    server: String,
    username: String,
    password: String,
}

impl RegistryAuth {
    pub fn new(server: &str, username: &str, password: &str) -> Self {
        Self {
            server: server.to_owned(),
            username: username.to_owned(),
            password: password.to_owned(),
        }
    }

    pub(crate) fn header(&self) -> String {
        URL_SAFE.encode(
            json!({
                "username": self.username,
                "password": self.password,
                "serveraddress": self.server,
            })
            .to_string(),
        )
    }

    pub(crate) fn secrets(&self) -> Secrets {
        let quoted = json!(self.password).to_string();
        let basic = format!("{}:{}", self.username, self.password);
        let mut hidden = vec![
            self.header(),
            STANDARD.encode(&basic),
            URL_SAFE.encode(&basic),
            quoted[1..quoted.len() - 1].to_owned(),
            self.password.clone(),
        ];
        hidden.retain(|_| !self.password.is_empty());
        Secrets(hidden)
    }
}

impl fmt::Debug for RegistryAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RegistryAuth")
            .field("server", &self.server)
            .finish_non_exhaustive()
    }
}

#[derive(Default)]
pub(crate) struct Secrets(Vec<String>);

impl Secrets {
    pub(crate) fn remove_from(&self, text: &str) -> String {
        self.0
            .iter()
            .fold(text.to_owned(), |text, hidden| text.replace(hidden, "***"))
    }
}
