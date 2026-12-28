use keel::sdk::serde_json::Value;
use keel::sdk::{
    Phrase, ProgramOffer, ProgramPresence, ProgramRefusal, ProgramSystem, SetupWords, WindowWords,
};

const DOCKER: &str = "docker";
const PODMAN: &str = "podman";
const DENIED: &str = "software.deny";
const RUN: &str = "; run: ";
const ACCEPT: &str = "keel containers setup --shared-ids=accept";
const MEMORY_GB: u64 = 8;

pub(crate) fn tell(offers: &[ProgramOffer]) -> SetupWords {
    let offer = offers.first();
    let objection =
        offer.and_then(|offer| objection(offer).map(|phrase| (phrase, unchanged(offer))));
    let (refusal, on) = match objection {
        Some((refusal, unchanged)) => (Some(refusal), unchanged),
        None => (None, on(offer)),
    };
    SetupWords {
        refusal,
        installs: offer.and_then(installs),
        on,
        off: off(offer),
        unfinished: Some(say("unfinished")),
    }
}

fn say(key: &str) -> Phrase {
    Phrase::new(format!("product.containers.setup.{key}"))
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
    let detail = refusal.detail.as_deref().unwrap_or_default();
    Some(match refusal.key.as_str() {
        "not_debian" => not_debian(&offer.system),
        "two_engines" => say("two_engines"),
        "no_docker" => say("no_docker"),
        "open_storage" => match detail.split_once(RUN) {
            Some((_, command)) => say("open_storage").with("command", command),
            None => refused(refusal),
        },
        _ => refused(refusal),
    })
}

fn not_debian(system: &ProgramSystem) -> Phrase {
    let Some(id) = system.id.as_deref().filter(|id| !id.is_empty()) else {
        return say("not_debian_unnamed");
    };
    let mut rest = id.chars();
    let first = rest.next().map(|first| first.to_ascii_uppercase());
    let name: String = first.into_iter().chain(rest).collect();
    let version = system.version.as_deref().unwrap_or_default();
    say("not_debian").with("system", format!("{name} {version}").trim_end())
}

fn refused(refusal: &ProgramRefusal) -> Phrase {
    match refusal
        .detail
        .as_deref()
        .filter(|detail| !detail.is_empty())
    {
        Some(detail) => say("refused").with("detail", detail),
        None => say("refused_unnamed").with("key", refusal.key.as_str()),
    }
}

fn unchanged(offer: &ProgramOffer) -> WindowWords {
    let key = match &offer.refusal {
        Some(refusal) if refusal.key == "not_debian" => "unchanged_debian",
        _ => "unchanged",
    };
    WindowWords {
        text: vec![say(key)],
        ..WindowWords::default()
    }
}

fn on(offer: Option<&ProgramOffer>) -> WindowWords {
    let section = say("added_section");
    let known = offer.and_then(|offer| {
        let facts = offer.facts.as_ref()?;
        let engine = facts["engine"].as_str()?;
        Some((offer.state, facts, engine, engine_name(engine)?))
    });
    let Some((state, facts, engine, name)) = known else {
        return WindowWords {
            text: vec![say("on_unknown")],
            items: vec![section],
            ..WindowWords::default()
        };
    };
    let mut words = WindowWords::default();
    let found = facts["found"].as_array();
    if found.is_some_and(|found| found.iter().any(|one| one == engine)) {
        words.banner = Some(already(name, facts));
    } else {
        words.text.push(say("on_podman"));
    }
    let separates = facts["separateIds"].as_bool();
    if engine == DOCKER && separates != Some(true) && facts["sharedIds"] != "accept" {
        words.text.push(say(match separates {
            Some(_) => "docker_limited",
            None => "docker_unanswered",
        }));
        words.text.push(say("docker_root").with("command", ACCEPT));
    }
    if engine == PODMAN && facts["other"] == DOCKER {
        words.text.push(say("docker_unseen"));
    }
    if state != ProgramPresence::Installed {
        words.items.push(match engine {
            DOCKER => say("added_docker"),
            _ => say("added_podman").with("memory", MEMORY_GB),
        });
    }
    words.items.push(section);
    words
}

fn already(engine: &str, facts: &Value) -> Phrase {
    match (facts["version"].as_str(), facts["containers"].as_u64()) {
        (Some(version), Some(0)) => say("found_empty")
            .with("engine", engine)
            .with("version", upstream(version)),
        (Some(version), Some(count)) => say("found")
            .with("engine", engine)
            .with("version", upstream(version))
            .with("count", count),
        _ => say("found_unknown").with("engine", engine),
    }
}

fn installs(offer: &ProgramOffer) -> Option<Phrase> {
    let packages = &offer.packages;
    if packages.is_empty() {
        return None;
    }
    let podman = packages
        .iter()
        .find(|package| package.name == PODMAN)
        .and_then(|package| package.version.as_deref())
        .map(upstream);
    Some(match podman {
        Some(version) if packages.len() > 1 => say("installs_podman")
            .with("version", version)
            .with("count", packages.len() - 1),
        Some(version) => say("installs_packages").with("packages", format!("Podman {version}")),
        None => {
            let names: Vec<&str> = packages
                .iter()
                .map(|package| package.name.as_str())
                .collect();
            say("installs_packages").with("packages", names.join(", "))
        }
    })
}

fn off(offer: Option<&ProgramOffer>) -> WindowWords {
    let facts = offer.and_then(|offer| offer.facts.as_ref());
    let count = facts.and_then(|facts| facts["containers"].as_u64());
    let text = match count.filter(|count| *count > 0) {
        Some(count) => say("off_counted").with("count", count),
        None => say("off"),
    };
    let engine = facts
        .and_then(|facts| facts["engine"].as_str())
        .and_then(engine_name);
    let kept = match engine {
        Some(engine) => say("off_kept").with("engine", engine),
        None => say("off_kept_unnamed"),
    };
    WindowWords {
        banner: None,
        text: vec![text],
        items: vec![kept, say("off_blocked")],
    }
}

fn engine_name(engine: &str) -> Option<&'static str> {
    match engine {
        DOCKER => Some("Docker"),
        PODMAN => Some("Podman"),
        _ => None,
    }
}

fn upstream(version: &str) -> &str {
    let version = version.split_once(':').map_or(version, |(_, rest)| rest);
    let end = version.find(['+', '-', '~']).unwrap_or(version.len());
    &version[..end]
}

#[cfg(test)]
mod tests {
    use keel::sdk::serde_json::{self, Map, json};
    use keel_containers_rules::policy::Policy;

    use super::*;

    const PREFIX: &str = "product.containers.setup.";

    fn offer(changed: Value) -> ProgramOffer {
        let mut offer = json!({
            "program": "containers", "state": "absent", "allowed": true,
            "system": { "id": "debian", "version": "13", "fits": true },
        });
        for (key, value) in changed.as_object().unwrap() {
            offer[key] = value.clone();
        }
        serde_json::from_value(offer).unwrap()
    }

    fn facts(engine: &str, found: &[&str], separate: Value) -> Value {
        json!({
            "engine": engine, "found": found, "version": "26.1.5+dfsg1", "containers": 6,
            "sharedIds": "refuse", "separateIds": separate, "other": null,
        })
    }

    fn keys<'a>(phrases: impl IntoIterator<Item = &'a Phrase>) -> Vec<String> {
        phrases
            .into_iter()
            .map(|phrase| phrase.key().replace(PREFIX, ""))
            .collect()
    }

    fn assert_said(words: &SetupWords) {
        let mut phrases: Vec<&Phrase> = words.refusal.iter().collect();
        phrases.extend(&words.installs);
        phrases.extend(&words.unfinished);
        for window in [&words.on, &words.off] {
            phrases.extend(&window.banner);
            phrases.extend(&window.text);
            phrases.extend(&window.items);
        }
        for (lang, catalogue) in crate::MANIFEST.i18n {
            let catalogue: Map<String, Value> = serde_json::from_str(catalogue).unwrap();
            let setup = &catalogue["product"]["containers"]["setup"];
            for phrase in &phrases {
                let key = phrase.key().replace(PREFIX, "");
                let one = phrase.params().get("count") == Some(&json!(1));
                let key = if one { format!("{key}_one") } else { key };
                let mut text = setup[&key]
                    .as_str()
                    .unwrap_or_else(|| panic!("{lang}: {key}"))
                    .to_owned();
                for (name, value) in phrase.params() {
                    let value = value
                        .as_str()
                        .map_or_else(|| value.to_string(), str::to_owned);
                    text = text.replace(&format!("{{{name}}}"), &value);
                }
                assert!(!text.contains('{'), "{lang}: {key}: {text}");
            }
        }
    }

    #[test]
    fn with_nothing_known_the_windows_still_say_what_happens() {
        let words = tell(&[]);
        assert_said(&words);
        assert_eq!(words.refusal, None);
        assert_eq!(keys(&words.on.text), ["on_unknown"]);
        assert_eq!(keys(&words.off.text), ["off"]);
        assert_eq!(keys(&words.unfinished), ["unfinished"]);
    }

    #[test]
    fn a_server_without_an_engine_gets_podman_with_its_packages_named() {
        let words = tell(&[offer(json!({
            "facts": facts("podman", &[], json!(true)),
            "packages": [
                { "name": "crun", "version": "1.21-1" },
                { "name": "podman", "version": "5.4.2+ds1-2+b1" },
            ],
        }))]);
        assert_said(&words);
        assert_eq!(words.on.banner, None);
        assert_eq!(keys(&words.on.text), ["on_podman"]);
        assert_eq!(keys(&words.on.items), ["added_podman", "added_section"]);
        let installs = words.installs.unwrap();
        assert_eq!(installs.params()["version"], "5.4.2");
        assert_eq!(installs.params()["count"], 1);
    }

    #[test]
    fn a_found_docker_is_limited_only_while_it_shares_user_numbers() {
        for (separate, text) in [
            (json!(false), vec!["docker_limited", "docker_root"]),
            (Value::Null, vec!["docker_unanswered", "docker_root"]),
            (json!(true), vec![]),
        ] {
            let words = tell(&[offer(json!({
                "state": "partial",
                "facts": facts("docker", &["docker"], separate),
                "packages": [{ "name": "nftables", "version": null }],
            }))]);
            assert_said(&words);
            assert_eq!(keys(&words.on.banner), ["found"]);
            assert_eq!(words.on.banner.unwrap().params()["version"], "26.1.5");
            assert_eq!(keys(&words.on.text), text);
            assert_eq!(keys(&words.on.items), ["added_docker", "added_section"]);
            assert_eq!(keys(&words.off.text), ["off_counted"]);
            assert_eq!(keys(&words.off.items), ["off_kept", "off_blocked"]);
        }
    }

    #[test]
    fn of_two_engines_the_window_says_that_docker_is_not_shown() {
        let mut both = facts("podman", &["docker", "podman"], json!(true));
        both["other"] = json!("docker");
        let words = tell(&[offer(json!({ "state": "installed", "facts": both }))]);
        assert_said(&words);
        assert_eq!(keys(&words.on.text), ["docker_unseen"]);
        assert_eq!(keys(&words.on.items), ["added_section"]);
    }

    #[test]
    fn every_refusal_has_words_and_an_installed_program_is_never_refused() {
        let open = "the storage is open; run: chmod 0700 /var/lib/containers/storage";
        let refusal =
            |key: &str, detail: &str| json!({ "refusal": { "key": key, "detail": detail } });
        let lacking = |key: &str| json!({ "allowed": false, "missing": { "key": key, "add": ["containers"] } });
        for (changed, expected) in [
            (refusal("not_debian", ""), "not_debian"),
            (refusal("open_storage", open), "open_storage"),
            (refusal("open_storage", "move the folder"), "refused"),
            (refusal("two_engines", ""), "two_engines"),
            (refusal("no_docker", ""), "no_docker"),
            (refusal("host.error.unsupported", ""), "refused_unnamed"),
            (lacking("software.deny"), "denied"),
            (lacking("software.allow"), "lacking"),
            (json!({ "allowed": false }), "not_allowed"),
        ] {
            let words = tell(&[offer(changed.clone())]);
            assert_said(&words);
            assert_eq!(keys(&words.refusal), [expected], "{changed}");
            let unchanged = match expected {
                "not_debian" => "unchanged_debian",
                _ => "unchanged",
            };
            assert_eq!(keys(&words.on.text), [unchanged], "{changed}");
            let mut installed = changed;
            installed["state"] = json!("installed");
            assert_eq!(tell(&[offer(installed)]).refusal, None);
        }
        let words = tell(&[offer(refusal("open_storage", open))]);
        assert_eq!(
            words.refusal.unwrap().params()["command"],
            "chmod 0700 /var/lib/containers/storage"
        );
    }

    #[test]
    fn the_memory_the_window_names_is_the_default_of_the_policy() {
        let policy = json!({ "site_users": { "from": 100_000, "to": 165_535 } });
        let policy = Policy::parse(&policy).unwrap();
        assert_eq!(policy.memory_max(), MEMORY_GB << 30);
    }
}
