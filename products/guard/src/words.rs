use keel::sdk::{
    Phrase, ProgramOffer, ProgramPresence, ProgramRefusal, ProgramSystem, SetupWords, WindowWords,
};

const DENIED: &str = "software.deny";
const NOT_DEBIAN: &str = "not_debian";

pub(crate) fn tell(offers: &[ProgramOffer]) -> SetupWords {
    let offer = offers.first();
    let refusal = offer.and_then(objection);
    let is_ready = offer.is_some_and(|offer| offer.state == ProgramPresence::Installed);
    let on = match (&refusal, is_ready) {
        (Some(_), _) => "unchanged",
        (None, true) => "on_ready",
        (None, false) => "on",
    };
    SetupWords {
        on: WindowWords {
            text: vec![say(on)],
            items: match refusal {
                Some(_) => Vec::new(),
                None => vec![say("on_closed")],
            },
            ..WindowWords::default()
        },
        refusal,
        installs: offer.and_then(installs),
        off: WindowWords {
            text: vec![say("off")],
            items: vec![say("off_kept"), say("off_first")],
            ..WindowWords::default()
        },
        unfinished: Some(say("unfinished")),
    }
}

fn say(key: &str) -> Phrase {
    Phrase::new(format!("product.guard.setup.{key}"))
}

fn objection(offer: &ProgramOffer) -> Option<Phrase> {
    if offer.state == ProgramPresence::Installed {
        return None;
    }
    if let Some(missing) = &offer.missing {
        return Some(match missing.key.as_str() {
            DENIED => say("denied"),
            key => say("lacking")
                .with("key", key)
                .with("add", missing.add.join(", ")),
        });
    }
    if !offer.allowed {
        return Some(say("not_allowed"));
    }
    let refusal = offer.refusal.as_ref()?;
    Some(match refusal.key.as_str() {
        NOT_DEBIAN => not_debian(&offer.system),
        _ => refused(refusal),
    })
}

fn not_debian(system: &ProgramSystem) -> Phrase {
    let Some(id) = system.id.as_deref().filter(|id| !id.is_empty()) else {
        return say("not_debian_unnamed");
    };
    let version = system.version.as_deref().unwrap_or_default();
    say(NOT_DEBIAN).with("system", format!("{id} {version}").trim_end())
}

fn refused(refusal: &ProgramRefusal) -> Phrase {
    let detail = refusal.detail.as_deref();
    match detail.filter(|detail| !detail.is_empty()) {
        Some(detail) => say("refused").with("detail", detail),
        None => say("refused_unnamed").with("key", refusal.key.as_str()),
    }
}

fn installs(offer: &ProgramOffer) -> Option<Phrase> {
    let packages = offer.packages.iter();
    let names: Vec<&str> = packages.map(|package| package.name.as_str()).collect();
    (!names.is_empty()).then(|| say("installs").with("packages", names.join(", ")))
}

#[cfg(test)]
mod tests {
    use keel::sdk::serde_json::{self, Value, json};

    use super::*;

    fn offer(changed: Value) -> ProgramOffer {
        let mut offer = json!({
            "program": "guard", "state": "absent", "allowed": true,
            "system": { "id": "debian", "version": "13", "fits": true },
        });
        for (key, value) in changed.as_object().unwrap() {
            offer[key] = value.clone();
        }
        serde_json::from_value(offer).unwrap()
    }

    #[test]
    fn the_windows_say_what_is_installed_and_that_the_rules_stay() {
        let absent = json!({ "packages": [{ "name": "nftables", "version": "1.1.3-1" }] });
        let words = tell(&[offer(absent)]);
        assert_eq!(words.refusal, None);
        assert_eq!(words.on.text, [say("on")]);
        assert_eq!(words.installs.unwrap().params()["packages"], "nftables");
        assert_eq!(words.off.items, [say("off_kept"), say("off_first")]);
        let words = tell(&[offer(json!({ "state": "installed" }))]);
        assert_eq!(words.on.text, [say("on_ready")]);
        assert_eq!(tell(&[]).on.text, [say("on")]);
    }

    #[test]
    fn every_refusal_has_a_phrase_and_an_installed_program_is_never_refused() {
        let refusal =
            |key: &str, detail: &str| json!({ "refusal": { "key": key, "detail": detail } });
        let lacking =
            |key: &str| json!({ "allowed": false, "missing": { "key": key, "add": ["guard"] } });
        let unnamed = json!({
            "system": { "id": null, "version": null, "fits": false },
            "refusal": { "key": "not_debian", "detail": "" },
        });
        for (changed, expected) in [
            (refusal(NOT_DEBIAN, ""), "not_debian"),
            (unnamed, "not_debian_unnamed"),
            (refusal("section", "firewall: open"), "refused"),
            (refusal("host.error.unsupported", ""), "refused_unnamed"),
            (lacking(DENIED), "denied"),
            (lacking("software.allow"), "lacking"),
            (json!({ "allowed": false }), "not_allowed"),
        ] {
            let words = tell(&[offer(changed.clone())]);
            assert_eq!(words.refusal.unwrap().key(), say(expected).key());
            assert_eq!(words.on.text, [say("unchanged")], "{changed}");
            let mut installed = changed;
            installed["state"] = json!("installed");
            assert_eq!(tell(&[offer(installed)]).refusal, None);
        }
    }
}
