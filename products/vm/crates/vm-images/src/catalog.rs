use std::collections::BTreeSet;

use keel::prelude::*;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QuerySelect};
use keel::sdk::serde_json;
use keel_vm_agent::images::url::{self, SCHEME};

use crate::api::{Arch, Family, Firmware};
use crate::functions::ADD;
use crate::image;
use crate::listing::{Words, arches, lacking};

pub(crate) const OPTIONS: &str = "vm.image.catalog.options";
pub(crate) const MAX_URL: usize = 2048;
const LIST: &str = "vm.image.catalog.list";
const BROKEN: &str = "vm.image.error.catalog_file";
const ENTRIES: &str = include_str!("../catalog.json");

#[derive(Clone, Copy, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "lowercase")]
pub(crate) enum Algorithm {
    Sha256,
    Sha512,
}

impl Algorithm {
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Algorithm::Sha256 => "SHA256",
            Algorithm::Sha512 => "SHA512",
        }
    }

    pub(crate) const fn digits(self) -> usize {
        match self {
            Algorithm::Sha256 => 64,
            Algorithm::Sha512 => 128,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
pub(crate) struct Sums {
    pub url: String,
    pub algorithm: Algorithm,
}

#[derive(Debug, Deserialize)]
#[serde(
    crate = "keel::sdk::serde",
    rename_all = "camelCase",
    deny_unknown_fields
)]
pub(crate) struct Entry {
    pub id: String,
    pub name: String,
    pub family: Family,
    pub arch: Arch,
    pub login: String,
    pub firmware: Firmware,
    pub min_disk_mib: u32,
    pub url: String,
    pub sums: Sums,
}

impl Entry {
    pub(crate) fn title(&self) -> String {
        titled(&self.name, self.arch.as_str())
    }
}

pub(crate) fn titled(name: &str, arch: &str) -> String {
    let suffix = format!(" ({arch})");
    if arch == Arch::X86_64.as_str() || name.ends_with(&suffix) {
        name.to_owned()
    } else {
        format!("{name}{suffix}")
    }
}

#[derive(Debug)]
pub(crate) struct Catalog {
    entries: Vec<Entry>,
}

impl Catalog {
    pub(crate) fn load() -> Result<Self> {
        let entries: Vec<Entry> = serde_json::from_str(ENTRIES)
            .map_err(|error| KeelError::internal(BROKEN).source(error))?;
        let mut ids = BTreeSet::new();
        for entry in &entries {
            let fit = ids.insert(entry.id.as_str())
                && https_url(&entry.url).is_some()
                && https_url(&entry.sums.url).is_some();
            if !fit {
                return Err(KeelError::internal(BROKEN).param("id", entry.id.as_str()));
            }
        }
        Ok(Self { entries })
    }

    pub(crate) fn entry(&self, id: &str) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.id == id)
    }

    fn matching(&self, search: &str) -> Vec<&Entry> {
        let search = search.to_lowercase();
        let mut found: Vec<&Entry> = self
            .entries
            .iter()
            .filter(|entry| entry.id == search || entry.title().to_lowercase().contains(&search))
            .collect();
        found.sort_by_key(|entry| (entry.name.as_str(), entry.arch == Arch::Aarch64));
        found
    }
}

pub(crate) fn https_url(text: &str) -> Option<String> {
    let (scheme, rest) = text.split_at_checked(SCHEME.len())?;
    let url = format!("{SCHEME}{rest}");
    let fit =
        scheme.eq_ignore_ascii_case(SCHEME) && text.len() <= MAX_URL && url::host(&url).is_some();
    fit.then_some(url)
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct CatalogRow {
    id: String,
    name: String,
    arch: Arch,
    login: String,
    min_disk: String,
    url: String,
    sums: String,
    algorithm: Algorithm,
    added: bool,
}

struct Entries {
    catalog: Arc<Catalog>,
}

#[async_trait]
impl ListSource for Entries {
    type Row = CatalogRow;

    async fn fetch(&self, call: &Call<ListQuery>, _: &ListSpec) -> Result<Page<CatalogRow>> {
        let query = call.params();
        if let Some(filter) = query.filters.first() {
            return Err(KeelError::validation("keel.error.list.not_filterable")
                .field("filters[0].key")
                .param("field", filter.key.clone()));
        }
        let mut found = self.catalog.matching(&query.search);
        if query
            .sort
            .as_ref()
            .is_some_and(|sort| sort.dir == SortDir::Desc)
        {
            found.sort_by(|one, other| other.name.cmp(&one.name));
        }
        let total = found.len() as u64;
        let size = query.page_size as usize;
        let start = (query.page as usize - 1).saturating_mul(size);
        let added: BTreeSet<String> = image::Entity::find()
            .select_only()
            .column(image::Column::Catalog)
            .filter(image::Column::State.eq(image::ACTIVE))
            .filter(image::Column::Catalog.is_not_null())
            .into_tuple::<String>()
            .all(call.db())
            .await?
            .into_iter()
            .collect();
        let words = Words::of(call)?;
        let rows = found
            .into_iter()
            .skip(start)
            .take(size)
            .map(|entry| CatalogRow {
                id: entry.id.clone(),
                name: entry.title(),
                arch: entry.arch,
                login: entry.login.clone(),
                min_disk: words.size(i64::from(entry.min_disk_mib)),
                url: entry.url.clone(),
                sums: entry.sums.url.clone(),
                algorithm: entry.sums.algorithm,
                added: added.contains(&entry.id),
            })
            .collect();
        Ok(Page::new(rows, total))
    }
}

pub(crate) fn list(catalog: Arc<Catalog>) -> FunctionDef {
    function::<ListQuery, Page<CatalogRow>>(LIST)
        .kind(Kind::List)
        .level(Level::Admin)
        .unowned()
        .ui(List::new("vm.image.catalog.list.title")
            .search(["name"])
            .column(Column::new("name", ColumnType::Text).sortable().primary())
            .column(Column::new("arch", ColumnType::Tag))
            .column(Column::new("added", ColumnType::Boolean))
            .column(Column::new("login", ColumnType::Text))
            .column(Column::new("minDisk", ColumnType::Text))
            .column(Column::new("algorithm", ColumnType::Tag))
            .action(
                Action::new("add", ActionRole::Button)
                    .screen(ADD)
                    .params([("from", "catalog"), ("catalog", "$id")]),
            )
            .row_actions(["add"])
            .invalidate_on(["vm.image.*"]))
        .default_sort("name", SortDir::Asc)
        .source(Entries { catalog })
}

pub(crate) fn options(catalog: Arc<Catalog>) -> FunctionDef {
    function::<OptionsQuery, Choices>(OPTIONS)
        .kind(Kind::Options)
        .level(Level::Admin)
        .unowned()
        .handler(move |call: Call<OptionsQuery>| {
            let catalog = Arc::clone(&catalog);
            async move {
                let query = call.params();
                let nodes = arches(&call).await?;
                let words = Words::of(&call)?;
                let mut found: Vec<(bool, &Entry)> = catalog
                    .matching(&query.search)
                    .into_iter()
                    .filter(|entry| query.values.is_empty() || query.values.contains(&entry.id))
                    .map(|entry| (lacking(&nodes, entry.arch.as_str()), entry))
                    .collect();
                found.sort_by_key(|(lacks, _)| *lacks);
                let data: Vec<Choice> = found
                    .into_iter()
                    .map(|(lacks, entry)| {
                        let choice = Choice::new(entry.id.clone(), entry.title());
                        if lacks {
                            choice.hint(words.no_node())
                        } else {
                            choice
                        }
                    })
                    .collect();
                Ok(Choices {
                    data,
                    more: false,
                    total: None,
                })
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shipped_catalogue_loads_and_names_each_image_file_of_its_sums_list_once() {
        let catalog = Catalog::load().expect("the catalogue of the crate");
        assert!(!catalog.entries.is_empty());
        for entry in &catalog.entries {
            let (folder, file) = entry.url.rsplit_once('/').expect("a path");
            let (sums, _) = entry.sums.url.rsplit_once('/').expect("a path");
            assert_eq!(folder, sums, "{}", entry.id);
            assert!(
                file.ends_with(".qcow2") || file.ends_with(".img"),
                "{}",
                entry.id
            );
            assert_eq!(
                entry.id,
                format!("{}-{}", base(&entry.id), entry.arch.as_str())
            );
        }
    }

    fn base(id: &str) -> &str {
        id.rsplit_once('-').map_or(id, |(base, _)| base)
    }

    #[test]
    fn an_address_of_an_image_is_https_to_a_named_host_on_port_443_without_credentials() {
        for good in [
            "https://cloud.debian.org/images/a.qcow2",
            "https://example.org:443/a.qcow2",
            "https://example.org/a.qcow2?signature=a%2Bb",
        ] {
            assert_eq!(https_url(good).as_deref(), Some(good), "{good}");
        }
        assert_eq!(
            https_url("HTTPS://Example.org/A.qcow2").as_deref(),
            Some("https://Example.org/A.qcow2")
        );
        for bad in [
            "http://example.org/a.qcow2",
            "ftp://example.org/a.qcow2",
            "https://user:secret@example.org/a.qcow2",
            "https://example.org:8443/a.qcow2",
            "https://example.org:/a.qcow2",
            "https://example.org",
            "https:///a.qcow2",
            "https://127.0.0.1/a.qcow2",
            "https://[2001:db8::1]/a.qcow2",
            "https://[not-an-ip]/a.qcow2",
            "https://[]/a.qcow2",
            "https://*/a.qcow2",
            "https://'/a.qcow2",
            "https://example.org/a.qcow2#part",
            "https://exa mple.org/a.qcow2",
            "https://example.org/a\"b.qcow2",
            "https://example.org/a.qcow2\n",
            "https:/é",
            "/a.qcow2",
            "",
        ] {
            assert_eq!(https_url(bad), None, "{bad:?}");
        }
    }
}
