use crate::check::{Texts, read};
use crate::fault::Fault;
use crate::manifest::App;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Broken {
    pub id: String,
    pub faults: Vec<Fault>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Catalog {
    pub apps: Vec<App>,
    pub broken: Vec<Broken>,
}

const REVISIONS: &str = include_str!("../catalog/revisions.txt");

macro_rules! shipped {
    ($id:literal, [$($file:literal),*]) => {
        Texts {
            id: $id,
            app: include_str!(concat!("../catalog/", $id, "/app.yaml")),
            setup: include_str!(concat!("../catalog/", $id, "/setup.yaml")),
            compose: include_str!(concat!("../catalog/", $id, "/compose.yaml")),
            files: &[$(($file, include_str!(concat!("../catalog/", $id, "/", $file)))),*],
            revisions: REVISIONS,
        }
    };
}

const SHIPPED: &[Texts<'static>] = &[
    shipped!("wordpress", ["setup.php", "workers.conf", "limits.ini"]),
    shipped!("nextcloud", ["setup.php"]),
    shipped!("gitea", ["setup.sh"]),
];

#[must_use]
pub fn catalog() -> Catalog {
    let mut catalog = Catalog::default();
    for texts in SHIPPED {
        match read(texts) {
            Ok(app) => catalog.apps.push(app),
            Err(faults) => catalog.broken.push(Broken {
                id: texts.id.to_owned(),
                faults,
            }),
        }
    }
    catalog
}
