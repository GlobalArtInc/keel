use keel_sdk::futures::StreamExt as _;
use keel_sdk::prelude::*;

use super::DOWNLOAD;
use super::back::Found;
use super::create::CONTENT_TYPE;
use super::restore::Pick;
use super::schedule::Working;
use super::storage::copy::Copies;
use super::storage::writable;

pub(super) fn download() -> FunctionDef {
    function::<Pick, DownloadFile>(DOWNLOAD)
        .level(Level::Admin)
        .unowned()
        .download(|call: Call<Pick>| async move {
            writable(call.principal(), DOWNLOAD)?;
            let name = call.params().archive.as_str();
            let used = call.require::<Working>()?.using(name).await;
            let download = match Found::of(&call, name).await? {
                Found::Here { path, bytes } => {
                    Download::file(name, CONTENT_TYPE, path).sized(bytes)
                }
                Found::There { copy, .. } => {
                    let copies = call.require::<dyn Copies>()?;
                    let opened = copies.open(call.db(), copy).await?;
                    let body = opened.body.map(move |piece| {
                        let _used = &used;
                        piece
                    });
                    Download::new(name, CONTENT_TYPE, body).sized(opened.size)
                }
            };
            Ok(download.into())
        })
}
