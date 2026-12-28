use keel::sdk::{Phrase, ProgramOffer, ProgramPackage, ProgramPresence, SetupWords, WindowWords};

const SERVER: &str = "bind9";

pub(crate) fn tell(offers: &[ProgramOffer]) -> SetupWords {
    let offer = offers.first();
    let is_ready = offer.is_some_and(|offer| offer.state == ProgramPresence::Installed);
    SetupWords {
        refusal: None,
        installs: offer.and_then(|offer| installs(&offer.packages)),
        on: WindowWords {
            text: vec![say(if is_ready { "on_ready" } else { "on" })],
            ..WindowWords::default()
        },
        off: WindowWords {
            text: vec![say("off")],
            items: vec![say("off_kept"), say("off_blocked")],
            ..WindowWords::default()
        },
        unfinished: Some(say("unfinished")),
    }
}

fn say(key: &str) -> Phrase {
    Phrase::new(format!("product.dns.setup.{key}"))
}

fn installs(packages: &[ProgramPackage]) -> Option<Phrase> {
    let names: Vec<&str> = packages
        .iter()
        .map(|package| package.name.as_str())
        .collect();
    let what = match names.contains(&SERVER) {
        true => "BIND".to_owned(),
        false => names.join(", "),
    };
    (!what.is_empty()).then(|| say("installs").with("packages", what))
}

#[cfg(test)]
mod tests {
    use keel::sdk::serde_json::{self, Value, json};

    use super::*;

    fn offer(state: &str, packages: &[&str]) -> ProgramOffer {
        let packages: Vec<Value> = packages
            .iter()
            .map(|name| json!({ "name": name }))
            .collect();
        serde_json::from_value(json!({
            "program": "bind", "state": state, "allowed": true, "packages": packages,
            "system": { "id": "debian", "version": "13", "fits": true },
        }))
        .unwrap()
    }

    #[test]
    fn the_windows_name_what_is_installed_and_every_phrase_has_words() {
        for (offers, on, installs) in [
            (vec![], "on", None),
            (
                vec![offer("absent", &["bind9-libs", "bind9"])],
                "on",
                Some("BIND"),
            ),
            (
                vec![offer("partial", &["bind9-utils"])],
                "on",
                Some("bind9-utils"),
            ),
            (vec![offer("partial", &[])], "on", None),
            (vec![offer("installed", &[])], "on_ready", None),
        ] {
            let words = tell(&offers);
            assert_eq!(words.refusal, None);
            assert_eq!(words.on.text, [say(on)]);
            let named = words
                .installs
                .as_ref()
                .map(|what| &what.params()["packages"]);
            assert_eq!(named, installs.map(|what| json!(what)).as_ref());
            let phrases = words.on.text.iter().chain(&words.off.text);
            let phrases = phrases.chain(&words.off.items).chain(&words.installs);
            for phrase in phrases.chain(&words.unfinished) {
                for (lang, catalogue) in crate::MANIFEST.i18n {
                    let catalogue: Value = serde_json::from_str(catalogue).unwrap();
                    let path = format!("/{}", phrase.key().replace('.', "/"));
                    assert!(catalogue.pointer(&path).is_some(), "{lang}: {path}");
                }
            }
        }
    }
}
