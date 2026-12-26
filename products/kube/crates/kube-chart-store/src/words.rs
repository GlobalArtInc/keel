use keel::prelude::*;
use keel::sdk::system::Texts;

pub(crate) struct Words {
    texts: Arc<dyn Texts>,
    lang: String,
}

impl Words {
    pub(crate) fn of<P>(call: &Call<P>) -> Result<Self> {
        Ok(Self {
            texts: call.require::<dyn Texts>()?,
            lang: call.principal().lang.clone(),
        })
    }

    pub(crate) fn say(&self, key: &str, params: Value) -> String {
        self.texts
            .text(&self.lang, key, &params)
            .unwrap_or_else(|| key.to_owned())
    }
}
