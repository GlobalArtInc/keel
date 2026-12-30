use keel::prelude::*;
use keel::sdk::system::Texts;

pub(super) struct Words {
    texts: Arc<dyn Texts>,
    lang: String,
}

impl Words {
    pub(super) fn of<P>(call: &Call<P>) -> Result<Self> {
        Ok(Self {
            texts: call.require::<dyn Texts>()?,
            lang: call.principal().lang.clone(),
        })
    }

    pub(super) fn say(&self, key: &str, params: Value) -> String {
        self.texts
            .text(&self.lang, key, &params)
            .unwrap_or_else(|| key.to_owned())
    }
}
