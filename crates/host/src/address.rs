use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, UdpSocket};
use std::sync::OnceLock;

use keel_sdk::prelude::*;
use keel_sdk::schemars::schema_for;
use keel_sdk::sea_orm::ConnectionTrait;
use keel_sdk::serde::de::DeserializeOwned;
use keel_sdk::system::Texts;
use keel_sdk::types::Check;
use keel_sdk::{AddressRecords, ServerAddress, ServerAddresses, serde_json};
use nix::ifaddrs::getifaddrs;
use nix::net::if_::InterfaceFlags;

pub(crate) const LIST: &str = "host.address.list";
pub(crate) const GET: &str = "host.address.get";
pub(crate) const EDIT: &str = "host.address.edit";
pub(crate) const MAIN: &str = "host.address.main";
pub(crate) const OPTIONS: &str = "host.address.options";
pub(crate) const OPTIONS6: &str = "host.address.options6";
pub(crate) const MENU_PATH: &str = "monitor/addresses";
pub(crate) const OUTSIDE_KEY: &str = "host.address.outside";
pub(crate) const MAIN_KEY: &str = "host.address.main";
const SET: &str = "settings.set";

const STATE_MAIN: &str = "main";
const STATE_SPARE: &str = "spare";
const STATE_INSIDE: &str = "inside";

const NOT_FOUND: &str = "keel.error.not_found";
const ERROR_STORED: &str = "keel.error.setting_value";
const ERROR_NOT_STARTED: &str = "host.error.not_started";
const ERROR_UNREADABLE: &str = "host.address.error.unreadable";
const NOTICE_TITLE: &str = "host.address.notice.title";
const NOTICE_TEXT: &str = "host.address.notice.text";
const NOTICE_OPEN: &str = "host.address.notice.open";
const HINT_MAIN: &str = "host.address.hint.main";
const HINT_MAIN_ON: &str = "host.address.hint.main_on";
const HINT_ON: &str = "host.address.hint.on";
const HINT_OTHER: &str = "host.address.hint.other";
const HINT_RECORDS: &str = "host.address.hint.records";

const SERIALISE: &str = "SELECT pg_advisory_xact_lock(hashtextextended('host:addresses', 0))";
const TEXT_MAX: usize = 64;
const MAX_OPTIONS: u32 = 100;
const PROBE: (Ipv4Addr, u16) = (Ipv4Addr::new(192, 0, 2, 1), 9);
const INNER: [&str; 11] = [
    "docker", "podman", "br-", "veth", "virbr", "cni", "flannel", "cali", "cilium", "lxc", "tap",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Found {
    address: IpAddr,
    interface: String,
    is_up: bool,
    is_point_to_point: bool,
}

pub(crate) trait Interfaces: Send + Sync {
    fn found(&self) -> Result<Vec<Found>>;
    fn route(&self) -> Option<IpAddr>;
}

pub(crate) struct Kernel;

impl Interfaces for Kernel {
    fn found(&self) -> Result<Vec<Found>> {
        let interfaces = getifaddrs().map_err(|error| {
            KeelError::unavailable(ERROR_UNREADABLE).param("detail", error.to_string())
        })?;
        Ok(interfaces
            .filter_map(|interface| {
                let socket = interface.address?;
                let address = match socket.as_sockaddr_in() {
                    Some(v4) => IpAddr::V4(v4.ip()),
                    None => IpAddr::V6(socket.as_sockaddr_in6()?.ip()),
                };
                Some(Found {
                    address,
                    interface: interface.interface_name,
                    is_up: interface.flags.contains(InterfaceFlags::IFF_UP),
                    is_point_to_point: interface.flags.contains(InterfaceFlags::IFF_POINTOPOINT),
                })
            })
            .collect())
    }

    fn route(&self) -> Option<IpAddr> {
        let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
        socket.connect(PROBE).ok()?;
        Some(socket.local_addr().ok()?.ip())
    }
}

impl Found {
    fn is_of_the_server(&self) -> bool {
        let is_link_local = match self.address {
            IpAddr::V4(address) => address.is_link_local(),
            IpAddr::V6(address) => address.is_unicast_link_local(),
        };
        self.is_up
            && !is_link_local
            && !self.address.is_loopback()
            && !self.address.is_unspecified()
            && !self.address.is_multicast()
            && !INNER
                .iter()
                .any(|prefix| self.interface.starts_with(prefix))
    }
}

fn is_internal(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => {
            let [first, second, ..] = address.octets();
            address.is_private() || (first == 100 && (64..128).contains(&second))
        }
        IpAddr::V6(address) => address.is_unique_local(),
    }
}

fn main_first(found: Vec<Found>, saved: Option<IpAddr>, route: Option<IpAddr>) -> Vec<Found> {
    let mut kept: Vec<Found> = Vec::new();
    for one in found.into_iter().filter(Found::is_of_the_server) {
        if !kept.iter().any(|earlier| earlier.address == one.address) {
            kept.push(one);
        }
    }
    let saved = saved.filter(IpAddr::is_ipv4);
    kept.sort_by_key(|one| {
        (
            one.address.is_ipv6(),
            Some(one.address) != saved,
            Some(one.address) != route,
            one.is_point_to_point,
            is_internal(one.address),
        )
    });
    let main = kept.first().map(|one| one.interface.clone());
    kept.retain(|one| !one.is_point_to_point || main.as_deref() == Some(one.interface.as_str()));
    kept
}

fn of_family(address: IpAddr) -> Check {
    match address {
        IpAddr::V4(_) => Check::Ipv4,
        IpAddr::V6(_) => Check::Ipv6,
    }
}

fn parsed(family: Check, text: &str) -> Option<IpAddr> {
    text.parse::<IpAddr>()
        .ok()
        .filter(|address| of_family(*address) == family)
}

pub(crate) struct Addresses {
    interfaces: Box<dyn Interfaces>,
    settings: OnceLock<Arc<dyn SettingsSource>>,
}

impl Addresses {
    pub(crate) fn new(interfaces: impl Interfaces + 'static) -> Self {
        Self {
            interfaces: Box::new(interfaces),
            settings: OnceLock::new(),
        }
    }

    pub(crate) fn attach(&self, ctx: &Context) -> Result<()> {
        if self
            .settings
            .set(ctx.require::<dyn SettingsSource>()?)
            .is_err()
        {
            tracing::warn!("the host module was attached twice; the first settings stand");
        }
        Ok(())
    }

    async fn stored<T: DeserializeOwned + Default>(&self, key: &str, db: &Db) -> Result<T> {
        let settings = self
            .settings
            .get()
            .ok_or_else(|| KeelError::unavailable(ERROR_NOT_STARTED))?;
        match settings.resolve(key, Id::ROOT_ACCOUNT, db).await? {
            None | Some(Value::Null) => Ok(T::default()),
            Some(value) => serde_json::from_value(value).map_err(|error| {
                KeelError::internal(ERROR_STORED)
                    .param("key", key)
                    .source(error)
            }),
        }
    }

    async fn standing(&self, address: &str, db: &Db) -> Result<ServerAddress> {
        let address = address.parse::<IpAddr>().ok();
        self.list(db)
            .await?
            .into_iter()
            .find(|one| Some(one.address) == address)
            .ok_or_else(|| KeelError::not_found(NOT_FOUND))
    }
}

#[async_trait]
impl ServerAddresses for Addresses {
    async fn list(&self, db: &Db) -> Result<Vec<ServerAddress>> {
        let outside: BTreeMap<String, String> = self.stored(OUTSIDE_KEY, db).await?;
        let saved: String = self.stored(MAIN_KEY, db).await?;
        let found = main_first(
            self.interfaces.found()?,
            saved.parse().ok(),
            self.interfaces.route(),
        );
        Ok(found
            .into_iter()
            .enumerate()
            .map(|(index, one)| ServerAddress {
                outside: outside
                    .get(&one.address.to_string())
                    .and_then(|text| outside_of(one.address, text)),
                address: one.address,
                interface: one.interface,
                is_main: index == 0,
            })
            .collect())
    }
}

fn outside_of(address: IpAddr, text: &str) -> Option<IpAddr> {
    let outside = parsed(of_family(address), text);
    if outside.is_none() {
        tracing::warn!(address = %address, outside = text, "the stored address for visitors is not an address of the same family and is left out");
    }
    outside.filter(|outside| *outside != address)
}

struct Words {
    texts: Arc<dyn Texts>,
    lang: String,
}

impl Words {
    fn of<P>(call: &Call<P>) -> Result<Self> {
        Ok(Self {
            texts: call.require::<dyn Texts>()?,
            lang: call.principal().lang.clone(),
        })
    }

    fn say(&self, key: &str, params: Value) -> String {
        self.texts
            .text(&self.lang, key, &params)
            .unwrap_or_else(|| key.to_owned())
    }
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars", rename = "HostAddressPick")]
struct Pick {
    #[schemars(length(min = 1, max = TEXT_MAX))]
    id: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel_sdk::schemars",
    rename = "HostAddressEdit",
    rename_all = "camelCase"
)]
struct AddressEdit {
    #[schemars(length(min = 1, max = TEXT_MAX))]
    id: String,
    #[serde(default)]
    #[schemars(length(max = TEXT_MAX))]
    address: Option<String>,
    #[serde(default)]
    #[schemars(length(max = TEXT_MAX), extend("x-ui" = json!({ "help": "host.address.outside_help" })))]
    outside: Option<String>,
    #[serde(default)]
    #[schemars(extend("x-keel" = json!({ "component": "dns" }), "x-ui" = json!({ "control": "checkbox", "caption": "host.address.caption.records", "helpFrom": "recordsHint" })))]
    records: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    records_offered: Option<bool>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde")]
#[schemars(crate = "keel_sdk::schemars", rename = "HostAddress")]
struct Shown {
    id: String,
    address: String,
    outside: Option<String>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel_sdk::schemars",
    rename = "HostAddressOpened",
    rename_all = "camelCase"
)]
struct Opened {
    id: String,
    address: String,
    outside: Option<String>,
    records_offered: bool,
    records_hint: Option<String>,
}

impl Shown {
    fn of(address: IpAddr, outside: Option<IpAddr>) -> Self {
        Self {
            id: address.to_string(),
            address: address.to_string(),
            outside: outside.map(|outside| outside.to_string()),
        }
    }
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel_sdk::serde", rename_all = "camelCase")]
#[schemars(
    crate = "keel_sdk::schemars",
    rename = "HostAddressRow",
    rename_all = "camelCase"
)]
struct AddressRow {
    id: String,
    address: String,
    state: String,
    outside: Option<String>,
    interface: String,
    can_be_main: bool,
}

impl From<ServerAddress> for AddressRow {
    fn from(one: ServerAddress) -> Self {
        Self {
            id: one.address.to_string(),
            address: one.address.to_string(),
            state: state_of(&one).to_owned(),
            outside: one.outside.map(|outside| outside.to_string()),
            interface: one.interface,
            can_be_main: one.address.is_ipv4() && !one.is_main,
        }
    }
}

fn state_of(one: &ServerAddress) -> &'static str {
    if !one.is_main {
        STATE_SPARE
    } else if one.outside.is_none() && is_internal(one.address) {
        STATE_INSIDE
    } else {
        STATE_MAIN
    }
}

fn notice(standing: &[ServerAddress], words: &Words) -> Option<Notice> {
    let inside = standing.iter().find(|one| state_of(one) == STATE_INSIDE)?;
    let address = inside.address.to_string();
    Some(
        Notice::new(words.say(NOTICE_TITLE, Value::Null))
            .tone(NoticeTone::Warning)
            .text(words.say(NOTICE_TEXT, json!({ "address": address })))
            .open(
                words.say(NOTICE_OPEN, Value::Null),
                EDIT,
                [("id".to_owned(), json!(address))],
            ),
    )
}

struct Listing(Arc<Addresses>);

#[async_trait]
impl ListSource for Listing {
    type Row = AddressRow;

    async fn fetch(&self, call: &Call<ListQuery>, _: &ListSpec) -> Result<Page<AddressRow>> {
        let mut standing = self.0.list(call.db()).await?;
        let notice = notice(&standing, &Words::of(call)?);
        let query = call.params();
        if let Some(sort) = &query.sort {
            match sort.key.as_str() {
                "interface" => {
                    standing.sort_by(|one, other| {
                        (&one.interface, one.address).cmp(&(&other.interface, other.address))
                    });
                }
                _ => standing.sort_by_key(|one| one.address),
            }
            if sort.dir == SortDir::Desc {
                standing.reverse();
            }
        }
        let total = standing.len() as u64;
        let size = query.page_size as usize;
        let data = standing
            .into_iter()
            .skip(size.saturating_mul(query.page.saturating_sub(1) as usize))
            .take(size)
            .map(AddressRow::from)
            .collect();
        let page = Page::new(data, total);
        Ok(match notice {
            Some(notice) => page.notice(notice),
            None => page,
        })
    }
}

fn list(addresses: Arc<Addresses>) -> FunctionDef {
    function::<ListQuery, Page<AddressRow>>(LIST)
        .kind(Kind::List)
        .level(Level::Admin)
        .unowned()
        .ui(List::new("host.address.list.title")
            .column(
                Column::new("address", ColumnType::Link)
                    .to(EDIT, [("id", "$id")])
                    .sortable()
                    .primary(),
            )
            .column(Column::new("state", ColumnType::Status).map([
                (STATE_MAIN, Tone::Success),
                (STATE_SPARE, Tone::Neutral),
                (STATE_INSIDE, Tone::Warning),
            ]))
            .column(Column::new("outside", ColumnType::Text))
            .column(Column::new("interface", ColumnType::Text).sortable())
            .action(
                Action::new("edit", ActionRole::Edit)
                    .screen(EDIT)
                    .params([("id", "$id")])
                    .default(),
            )
            .action(
                Action::new("main", ActionRole::Button)
                    .function(MAIN)
                    .params([("id", "$id")])
                    .icon("check")
                    .hidden_if("canBeMain == false"),
            )
            .action(Action::new("refresh", ActionRole::Refresh))
            .row_actions(["edit", "main"])
            .empty("host.address.empty", None)
            .invalidate_on(["host.address.*"]))
        .source(Listing(addresses))
}

fn get(addresses: Arc<Addresses>) -> FunctionDef {
    function::<Pick, Opened>(GET)
        .kind(Kind::Get)
        .level(Level::Admin)
        .unowned()
        .key("id")
        .handler(move |call: Call<Pick>| {
            let addresses = Arc::clone(&addresses);
            async move {
                let one = addresses.standing(&call.params().id, call.db()).await?;
                let records_hint = records_hint(&call, one.for_visitors()).await?;
                let Shown {
                    id,
                    address,
                    outside,
                } = Shown::of(one.address, one.outside);
                Ok(Opened {
                    id,
                    address,
                    outside,
                    records_offered: records_hint.is_some(),
                    records_hint,
                })
            }
        })
}

async fn records_hint<P>(call: &Call<P>, address: IpAddr) -> Result<Option<String>> {
    let Ok(records) = call.require::<dyn AddressRecords>() else {
        return Ok(None);
    };
    let found = records.count(call.db(), address).await?;
    if found.records == 0 {
        return Ok(None);
    }
    let params = json!({
        "address": address.to_string(),
        "records": found.records,
        "zones": found.zones,
    });
    Ok(Some(Words::of(call)?.say(HINT_RECORDS, params)))
}

fn edit(addresses: Arc<Addresses>) -> FunctionDef {
    function::<AddressEdit, Shown>(EDIT)
        .kind(Kind::Form)
        .level(Level::Admin)
        .unowned()
        .key("id")
        .ui(Form::new("host.address.edit.title")
            .read(GET)
            .page("main", ["address", "outside", "records"])
            .note("host.address.edit.note")
            .field("address")
            .readonly_if("$mode == 'edit'")
            .field("records")
            .show_if("recordsOffered"))
        .handler(move |call: Call<AddressEdit>| {
            let addresses = Arc::clone(&addresses);
            async move {
                let params = call.params();
                let tx = call.tx()?;
                tx.execute_unprepared(SERIALISE).await?;
                let before = addresses.standing(&params.id, tx).await?;
                let address = before.address;
                let outside = given(address, params.outside.as_deref())?;
                let mut kept: BTreeMap<String, String> = addresses.stored(OUTSIDE_KEY, tx).await?;
                match outside {
                    Some(outside) => kept.insert(address.to_string(), outside.to_string()),
                    None => kept.remove(&address.to_string()),
                };
                call.invoke(SET, json!({ "key": OUTSIDE_KEY, "value": kept }))
                    .await?;
                let (from, to) = (before.for_visitors(), outside.unwrap_or(address));
                if params.records
                    && from != to
                    && let Ok(records) = call.require::<dyn AddressRecords>()
                {
                    records.replace(&call.unit(), from, to).await?;
                }
                Ok(Shown::of(address, outside))
            }
        })
}

fn given(address: IpAddr, text: Option<&str>) -> Result<Option<IpAddr>> {
    let Some(text) = text.map(str::trim).filter(|text| !text.is_empty()) else {
        return Ok(None);
    };
    let family = of_family(address);
    match parsed(family, text) {
        Some(outside) => Ok(Some(outside).filter(|outside| *outside != address)),
        None => Err(KeelError::validation(family.key())
            .field("outside")
            .param("value", text)),
    }
}

fn main(addresses: Arc<Addresses>) -> FunctionDef {
    function::<Pick, Shown>(MAIN)
        .kind(Kind::Action)
        .level(Level::Admin)
        .unowned()
        .key("id")
        .handler(move |call: Call<Pick>| {
            let addresses = Arc::clone(&addresses);
            async move {
                let one = addresses.standing(&call.params().id, call.tx()?).await?;
                if one.address.is_ipv6() {
                    return Err(KeelError::not_found(NOT_FOUND));
                }
                let value = one.address.to_string();
                call.invoke(SET, json!({ "key": MAIN_KEY, "value": value }))
                    .await?;
                Ok(Shown::of(one.address, one.outside))
            }
        })
}

fn options(name: &str, family: Check, addresses: Arc<Addresses>) -> FunctionDef {
    function::<OptionsQuery, Choices>(name)
        .kind(Kind::Options)
        .level(Level::User)
        .unowned()
        .handler(move |call: Call<OptionsQuery>| {
            let addresses = Arc::clone(&addresses);
            async move {
                let standing = addresses.list(call.db()).await?;
                let offered = Offered {
                    known: known(&call, &standing, family)?,
                    other: Words::of(&call)?.say(HINT_OTHER, Value::Null),
                    family,
                };
                Ok(offered.answer(call.params()))
            }
        })
}

type Known = Vec<(IpAddr, Option<String>)>;

fn known<P>(call: &Call<P>, standing: &[ServerAddress], family: Check) -> Result<Known> {
    let words = Words::of(call)?;
    let sees_inside = call.principal().level >= Level::Admin;
    let mut known: Known = Vec::new();
    for one in standing {
        let shown = one.for_visitors();
        let is_hidden = !sees_inside && !one.is_main && is_internal(shown);
        if of_family(shown) != family
            || is_hidden
            || known.iter().any(|(address, _)| *address == shown)
        {
            continue;
        }
        let params = json!({ "address": one.address.to_string() });
        let hint = match (one.is_main, sees_inside && one.outside.is_some()) {
            (true, true) => Some(words.say(HINT_MAIN_ON, params)),
            (true, false) => Some(words.say(HINT_MAIN, Value::Null)),
            (false, true) => Some(words.say(HINT_ON, params)),
            (false, false) => None,
        };
        known.push((shown, hint));
    }
    Ok(known)
}

struct Offered {
    known: Known,
    other: String,
    family: Check,
}

impl Offered {
    fn answer(self, query: &OptionsQuery) -> Choices {
        if !query.values.is_empty() {
            return Choices {
                data: query
                    .values
                    .iter()
                    .filter_map(|value| self.named(value))
                    .collect(),
                more: false,
                total: None,
            };
        }
        let search = query.search.trim().to_ascii_lowercase();
        let typed = parsed(self.family, &search)
            .filter(|typed| !self.known.iter().any(|(address, _)| address == typed));
        let mut data: Vec<Choice> = typed
            .map(|typed| choice(typed.to_string(), Some(self.other)))
            .into_iter()
            .collect();
        data.extend(
            self.known
                .into_iter()
                .map(|(address, hint)| (address.to_string(), hint))
                .filter(|(address, _)| typed.is_some() || address.contains(&search))
                .map(|(address, hint)| choice(address, hint)),
        );
        if let Some(cursor) = &query.cursor {
            let seen = data
                .iter()
                .position(|choice| choice.value == *cursor)
                .map_or(data.len(), |at| at + 1);
            data.drain(..seen);
        }
        let limit = query.limit.clamp(1, MAX_OPTIONS) as usize;
        let more = data.len() > limit;
        data.truncate(limit);
        Choices {
            data,
            more,
            total: None,
        }
    }

    fn named(&self, value: &str) -> Option<Choice> {
        let wanted = parsed(self.family, value)?;
        let hint = self
            .known
            .iter()
            .find(|(address, _)| *address == wanted)
            .map_or_else(|| Some(self.other.clone()), |(_, hint)| hint.clone());
        Some(choice(value.to_owned(), hint))
    }
}

fn choice(address: String, hint: Option<String>) -> Choice {
    let choice = Choice::new(address.clone(), address);
    match hint {
        Some(hint) => choice.hint(hint),
        None => choice,
    }
}

pub(crate) fn register(r: &mut Registrar, addresses: &Arc<Addresses>) {
    let shared = || Arc::clone(addresses);
    r.require::<dyn SettingsSource>()
        .provide::<dyn ServerAddresses>(shared())
        .function(list(shared()))
        .function(get(shared()))
        .function(edit(shared()))
        .function(main(shared()))
        .function(options(OPTIONS, Check::Ipv4, shared()))
        .function(options(OPTIONS6, Check::Ipv6, shared()))
        .menu(MenuNode::new(MENU_PATH, LIST).icon("network").order(25))
        .contribute(
            SettingDef::new(OUTSIDE_KEY, schema_for!(BTreeMap<String, String>))
                .default(json!({}))
                .level(Level::Admin),
        )
        .contribute(
            SettingDef::new(MAIN_KEY, schema_for!(String))
                .default("")
                .level(Level::Admin),
        );
}

#[cfg(test)]
mod tests {
    use std::sync::{Mutex, MutexGuard};

    use keel_testkit::{Harness, Who};

    use super::*;

    fn found(interface: &str, address: &str) -> Found {
        Found {
            address: address.parse().unwrap(),
            interface: interface.to_owned(),
            is_up: true,
            is_point_to_point: false,
        }
    }

    fn line(interface: &str, address: &str) -> Found {
        Found {
            is_point_to_point: true,
            ..found(interface, address)
        }
    }

    fn picked(found: Vec<Found>, saved: Option<&str>, route: Option<&str>) -> Vec<String> {
        let parsed = |text: &str| text.parse().unwrap();
        main_first(found, saved.map(parsed), route.map(parsed))
            .into_iter()
            .map(|one| one.address.to_string())
            .collect()
    }

    #[test]
    fn only_the_addresses_of_the_server_itself_are_kept() {
        let mut down = found("eth9", "10.0.0.99");
        down.is_up = false;
        let all = vec![
            found("lo", "127.0.0.1"),
            found("lo", "::1"),
            found("docker0", "172.17.0.1"),
            found("br-1f2e3d", "172.18.0.1"),
            found("veth12", "169.254.1.1"),
            found("eth0", "fe80::1"),
            down,
            line("wg0", "10.8.0.1"),
            found("eth0", "10.0.0.15"),
            found("eth1", "10.0.0.15"),
            found("eth0", "2001:db8::15"),
        ];
        assert_eq!(
            picked(all, None, Some("10.0.0.15")),
            ["10.0.0.15", "2001:db8::15"]
        );
    }

    #[test]
    fn the_saved_address_is_the_main_one_then_the_route_then_the_first_public() {
        let all = || {
            vec![
                found("eth0", "10.0.0.15"),
                found("eth1", "203.0.113.7"),
                found("eth2", "10.0.0.16"),
            ]
        };
        let route = Some("10.0.0.15");
        assert_eq!(picked(all(), Some("10.0.0.16"), route)[0], "10.0.0.16");
        assert_eq!(picked(all(), Some("10.0.0.99"), route)[0], "10.0.0.15");
        assert_eq!(picked(all(), None, Some("172.17.0.1"))[0], "203.0.113.7");
        assert_eq!(picked(all(), None, None)[0], "203.0.113.7");
        assert_eq!(
            picked(vec![found("eth0", "10.0.0.15")], None, None),
            ["10.0.0.15"]
        );
    }

    #[test]
    fn an_ipv4_address_is_the_main_one_before_any_ipv6() {
        let all = || vec![found("eth0", "2001:db8::15"), found("eth0", "10.0.0.15")];
        for saved in [None, Some("2001:db8::15")] {
            assert_eq!(picked(all(), saved, None), ["10.0.0.15", "2001:db8::15"]);
        }
        let v6 = || vec![found("eth0", "2001:db8::15"), found("eth0", "2001:db8::16")];
        assert_eq!(picked(v6(), Some("2001:db8::16"), None)[0], "2001:db8::15");
    }

    #[test]
    fn a_point_to_point_address_is_kept_only_as_the_main_one() {
        let all = || vec![line("ppp0", "203.0.113.7"), found("eth0", "10.0.0.15")];
        assert_eq!(
            picked(all(), None, Some("203.0.113.7")),
            ["203.0.113.7", "10.0.0.15"]
        );
        assert_eq!(picked(all(), None, Some("10.0.0.15")), ["10.0.0.15"]);
        assert_eq!(picked(all(), None, None), ["10.0.0.15"]);
    }

    struct Behind;

    impl Interfaces for Behind {
        fn found(&self) -> Result<Vec<Found>> {
            Ok(vec![
                found("eth0", "10.0.0.16"),
                found("eth0", "10.0.0.15"),
                found("eth0", "2001:db8::15"),
            ])
        }

        fn route(&self) -> Option<IpAddr> {
            Some(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 15)))
        }
    }

    #[derive(Default)]
    struct Kept(Mutex<BTreeMap<String, Value>>);

    impl Kept {
        fn values(&self) -> MutexGuard<'_, BTreeMap<String, Value>> {
            self.0.lock().unwrap()
        }
    }

    #[async_trait]
    impl SettingsSource for Kept {
        async fn resolve(&self, key: &str, _: Id, _: &Db) -> Result<Option<Value>> {
            Ok(self.values().get(key).cloned())
        }
    }

    #[derive(Deserialize, Serialize, JsonSchema)]
    #[serde(crate = "keel_sdk::serde")]
    #[schemars(crate = "keel_sdk::schemars")]
    struct Setting {
        key: String,
        value: Value,
    }

    fn settings(r: &mut Registrar) -> Result<()> {
        let kept = Arc::new(Kept::default());
        r.provide::<dyn SettingsSource>(kept.clone()).function(
            function::<Setting, Setting>(SET)
                .kind(Kind::Action)
                .level(Level::Admin)
                .unowned()
                .handler(move |call: Call<Setting>| {
                    let kept = Arc::clone(&kept);
                    async move {
                        let key = call.params().key.clone();
                        let value = call.params().value.clone();
                        kept.values().insert(key.clone(), value.clone());
                        Ok(Setting { key, value })
                    }
                }),
        );
        Ok(())
    }

    fn host(r: &mut Registrar) -> Result<()> {
        let addresses = Arc::new(Addresses::new(Behind));
        register(r, &addresses);
        r.require::<dyn Texts>()
            .i18n("en", include_str!("../i18n/en.json"))
            .attach(move |ctx| async move { addresses.attach(&ctx) });
        Ok(())
    }

    static SETTINGS: ModuleDef = ModuleDef {
        id: "settings",
        version: "0.0.1",
        sdk: VERSION,
        requires: &[],
        migrations: None,
        init: settings,
    };

    static HOST: ModuleDef = ModuleDef {
        id: "host",
        version: "0.0.1",
        sdk: VERSION,
        requires: &[],
        migrations: None,
        init: host,
    };

    async fn behind() -> Harness {
        Harness::new().module(&SETTINGS).module(&HOST).boot().await
    }

    async fn data(harness: &Harness, who: Who, function: &str, params: Value) -> Value {
        let reply = harness.call(who, function, params).await;
        reply
            .data()
            .unwrap_or_else(|| panic!("{function}: {:?}", reply.error()))
            .clone()
    }

    async fn offered(
        harness: &Harness,
        who: Who,
        function: &str,
        query: Value,
    ) -> Vec<(String, Option<String>)> {
        let choices = data(harness, who, function, query).await;
        let choices: Choices = serde_json::from_value(choices).unwrap();
        choices
            .data
            .into_iter()
            .map(|choice| {
                assert_eq!(choice.value, choice.label);
                (choice.value, choice.hint)
            })
            .collect()
    }

    fn named(address: &str, hint: &str) -> (String, Option<String>) {
        (address.to_owned(), Some(hint.to_owned()))
    }

    async fn outside(harness: &Harness, address: &str, outside: Value) {
        let params = json!({ "id": address, "outside": outside });
        data(harness, Who::Admin, EDIT, params).await;
    }

    #[tokio::test]
    async fn an_internal_main_address_is_noticed_until_its_outside_address_is_given() {
        let harness = behind().await;
        let states = |page: &Value| {
            page["data"]
                .as_array()
                .unwrap()
                .iter()
                .map(|row| {
                    let text = |key: &str| row[key].as_str().unwrap_or("-").to_owned();
                    format!("{} {} {}", text("id"), text("state"), text("outside"))
                })
                .collect::<Vec<_>>()
        };
        let page = data(&harness, Who::Admin, LIST, json!({})).await;
        assert_eq!(
            states(&page),
            [
                "10.0.0.15 inside -",
                "10.0.0.16 spare -",
                "2001:db8::15 spare -"
            ]
        );
        let offered: Vec<&Value> = page["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| &row["canBeMain"])
            .collect();
        assert_eq!(offered, [&json!(false), &json!(true), &json!(false)]);
        let v6 = json!({ "id": "2001:db8::15" });
        let refused = harness.call(Who::Admin, MAIN, v6).await;
        assert_eq!(refused.error().expect("not an IPv4 address").key, NOT_FOUND);
        assert_eq!(page["notice"]["tone"], json!("warning"));
        assert_eq!(page["notice"]["open"]["screen"], json!(EDIT));
        assert_eq!(
            page["notice"]["open"]["params"],
            json!({ "id": "10.0.0.15" })
        );

        for refused in ["2001:db8::1", "203.0.113", "shop.example"] {
            let params = json!({ "id": "10.0.0.15", "outside": refused });
            let reply = harness.call(Who::Admin, EDIT, params).await;
            let error = reply.error().expect("not an IPv4 address");
            assert_eq!(error.fields[0].path, "outside", "{refused}");
        }
        let params = json!({ "id": "10.0.0.99", "outside": "203.0.113.10" });
        let gone = harness.call(Who::Admin, EDIT, params).await;
        assert_eq!(gone.error().expect("no such address").key, NOT_FOUND);

        outside(&harness, "10.0.0.15", json!("203.0.113.10")).await;
        let page = data(&harness, Who::Admin, LIST, json!({})).await;
        assert_eq!(states(&page)[0], "10.0.0.15 main 203.0.113.10");
        assert!(page.get("notice").is_none(), "{page}");
        let read = data(&harness, Who::Admin, GET, json!({ "id": "10.0.0.15" })).await;
        assert_eq!(read["outside"], json!("203.0.113.10"));
        assert_eq!(read["recordsOffered"], json!(false));
        assert_eq!(read["recordsHint"], Value::Null);

        data(&harness, Who::Admin, MAIN, json!({ "id": "10.0.0.16" })).await;
        let page = data(&harness, Who::Admin, LIST, json!({})).await;
        assert_eq!(states(&page)[0], "10.0.0.16 inside -");
        outside(&harness, "10.0.0.15", Value::Null).await;
        let read = data(&harness, Who::Admin, GET, json!({ "id": "10.0.0.15" })).await;
        assert_eq!(read["outside"], Value::Null);
        harness.finish().await;
    }

    #[tokio::test]
    async fn the_options_offer_the_main_address_first_and_any_address_typed_in() {
        let harness = behind().await;
        let all = json!({});
        assert_eq!(
            offered(&harness, Who::A1, OPTIONS, all.clone()).await,
            [named("10.0.0.15", "Main")]
        );
        outside(&harness, "10.0.0.15", json!("203.0.113.10")).await;
        outside(&harness, "10.0.0.16", json!("203.0.113.11")).await;
        let main = named("203.0.113.10", "Main, 10.0.0.15 on the server");
        let spare = named("203.0.113.11", "10.0.0.16 on the server");
        assert_eq!(
            offered(&harness, Who::Admin, OPTIONS, all.clone()).await,
            [main.clone(), spare.clone()]
        );
        assert_eq!(
            offered(&harness, Who::A1, OPTIONS, all.clone()).await,
            [
                named("203.0.113.10", "Main"),
                ("203.0.113.11".to_owned(), None)
            ]
        );
        let other = named("198.51.100.7", "Another address");
        for (query, expected) in [
            (
                json!({ "search": "198.51.100.7" }),
                vec![other.clone(), main.clone(), spare.clone()],
            ),
            (json!({ "search": "113.11" }), vec![spare]),
            (json!({ "search": "shop" }), vec![]),
            (
                json!({ "values": ["198.51.100.7", "203.0.113.10", "shop", "2001:db8::7"] }),
                vec![other, main],
            ),
            (
                json!({ "limit": 1, "cursor": "203.0.113.10" }),
                vec![named("203.0.113.11", "10.0.0.16 on the server")],
            ),
        ] {
            assert_eq!(
                offered(&harness, Who::Admin, OPTIONS, query.clone()).await,
                expected,
                "{query}"
            );
        }
        assert_eq!(
            offered(&harness, Who::A1, OPTIONS6, all).await,
            [("2001:db8::15".to_owned(), None)]
        );
        assert_eq!(
            offered(
                &harness,
                Who::A1,
                OPTIONS6,
                json!({ "search": "2001:DB8::7" })
            )
            .await[0],
            named("2001:db8::7", "Another address")
        );
        harness.finish().await;
    }
}
