use keel::sdk::system::SecretCipher;
use keel_kube_client::{Authority, Client, Credential, SecretText, Server};

use crate::cluster;

pub(crate) struct Refused;

pub(crate) fn client(row: &cluster::Model, cipher: &dyn SecretCipher) -> Result<Client, Refused> {
    let sealed = row.credential_sealed.as_deref().ok_or(Refused)?;
    let opened = cipher.open(sealed).map_err(|_| Refused)?;
    let token = String::from_utf8(opened).map_err(|_| Refused)?;
    let server = Server::parse(&row.server).map_err(|_| Refused)?;
    let authority = Authority::from_pem(&row.authority).map_err(|_| Refused)?;
    Client::new(
        server,
        &authority,
        Credential::Token(SecretText::new(token)),
    )
    .map_err(|_| Refused)
}
