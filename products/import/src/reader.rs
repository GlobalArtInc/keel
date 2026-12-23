use keel::prelude::*;

pub(crate) const READER: &str = "import.reader";
pub(crate) const FILE_NAME: &str = "read-mgr5.py";
pub(crate) const TYPE: &str = "text/x-python; charset=utf-8";
pub(crate) const SOURCE: &[u8] = include_bytes!("../reader/read-mgr5.py");

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "ImportReaderParams")]
pub(crate) struct Nothing {}

pub(crate) fn download() -> FunctionDef {
    function::<Nothing, DownloadFile>(READER)
        .level(Level::Admin)
        .unowned()
        .download(|_: Call<Nothing>| async { Ok(Download::bytes(FILE_NAME, TYPE, SOURCE).into()) })
}
