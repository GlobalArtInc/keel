use keel::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "lowercase")]
pub(crate) enum Category {
    Site,
    Files,
    Code,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "lowercase")]
pub(crate) enum Reason {
    Memory,
    Unknown,
}

#[derive(Clone, Copy, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct Memory {
    pub(crate) least: u64,
    pub(crate) advised: u64,
    pub(crate) limit: u64,
}

pub(crate) struct Shelved {
    pub(crate) id: &'static str,
    pub(crate) name: &'static str,
    pub(crate) category: Category,
    pub(crate) version: &'static str,
    pub(crate) website: &'static str,
    pub(crate) license: &'static str,
    pub(crate) memory: Memory,
    pub(crate) disk: u64,
    pub(crate) kind: &'static str,
    pub(crate) icon: &'static str,
    pub(crate) hue: u16,
}

impl Shelved {
    pub(crate) fn refusal(&self, memory: Option<u64>) -> Option<Reason> {
        match memory {
            None => Some(Reason::Unknown),
            Some(total) if total < self.memory.least => Some(Reason::Memory),
            Some(_) => None,
        }
    }
}

pub(crate) const APPS: [Shelved; 3] = [
    Shelved {
        id: "wordpress",
        name: "WordPress",
        category: Category::Site,
        version: "PHP 8.4",
        website: "https://wordpress.org",
        license: "GPL-2.0-or-later",
        memory: Memory {
            least: 1536,
            advised: 2048,
            limit: 1280,
        },
        disk: 2048,
        kind: "hosting.app.kind.wordpress",
        icon: "square-pen",
        hue: 250,
    },
    Shelved {
        id: "nextcloud",
        name: "Nextcloud",
        category: Category::Files,
        version: "35.0.4",
        website: "https://nextcloud.com",
        license: "AGPL-3.0-or-later",
        memory: Memory {
            least: 2800,
            advised: 3800,
            limit: 2688,
        },
        disk: 4096,
        kind: "hosting.app.kind.nextcloud",
        icon: "cloud",
        hue: 200,
    },
    Shelved {
        id: "gitea",
        name: "Gitea",
        category: Category::Code,
        version: "29.0.0",
        website: "https://about.gitea.com",
        license: "MIT",
        memory: Memory {
            least: 900,
            advised: 1800,
            limit: 512,
        },
        disk: 1024,
        kind: "hosting.app.kind.gitea",
        icon: "git-branch",
        hue: 145,
    },
];
