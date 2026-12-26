use keel::prelude::*;
use keel::sdk::system::Texts;
use keel_containers_servers::api::{Reader, Servers};

pub(crate) fn say(texts: &dyn Texts, lang: &str, key: &str, params: Value) -> String {
    texts
        .text(lang, key, &params)
        .unwrap_or_else(|| key.to_owned())
}

pub(crate) fn some_names(names: Vec<String>) -> Option<Vec<String>> {
    (!names.is_empty()).then_some(names)
}

pub(crate) async fn notes<P>(call: &Call<P>, mut notes: Vec<String>) -> Result<Vec<String>> {
    let texts = call.require::<dyn Texts>()?;
    let reader = Reader {
        texts: texts.as_ref(),
        lang: &call.principal().lang,
        tz: call.tz(),
        now: call.require::<dyn Clock>()?.now(),
    };
    let servers = call.require::<dyn Servers>()?;
    notes.extend(servers.notes(call.db(), reader).await?);
    Ok(notes)
}

pub(crate) fn on_row(id: &str, function: &str, icon: &str, hidden: &str) -> Action {
    Action::new(id, ActionRole::Button)
        .function(function)
        .params([("id", "$id")])
        .icon(icon)
        .hidden_if(hidden)
}

pub(crate) fn removing(shown: &str, by_name: bool) -> ConfirmDetails {
    ConfirmDetails {
        destructive: true,
        items: Some(shown.to_owned()),
        input: by_name.then_some(ConfirmInput::Name),
        ..ConfirmDetails::default()
    }
}
