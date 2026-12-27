use std::io;
use std::net::IpAddr;

pub(crate) async fn look_up(name: String, port: u16) -> io::Result<Vec<IpAddr>> {
    let found = tokio::net::lookup_host((name, port)).await?;
    Ok(found.map(|place| place.ip()).collect())
}
