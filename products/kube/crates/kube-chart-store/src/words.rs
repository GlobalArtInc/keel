use keel::prelude::*;
use keel::sdk::system::Texts;
use keel_kube_clusters::api::Refusal;

pub(crate) struct Words {
    texts: Arc<dyn Texts>,
    lang: String,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars", rename = "KubeChartRefusal")]
pub(crate) struct RefusalView {
    reason: &'static str,
    title: String,
    text: String,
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

    pub(crate) fn refused(&self, refusal: &Refusal) -> RefusalView {
        let [title, text] = refusal.words(self.texts.as_ref(), &self.lang);
        RefusalView {
            reason: refusal.reason(),
            title,
            text,
        }
    }
}
