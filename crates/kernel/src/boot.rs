use chrono_tz::Tz;
use keel_sdk::system::{
    ManifestPatch, ManifestSource, PreferenceSource, ProblemCounter, SecondFactorSource,
};
use keel_sdk::{DashboardShortcut, DashboardWidget, Db, KeelError, ProductManifest};
use keel_types::{
    Boot, BootBrand, BootPrincipal, BootProblems, BootProduct, BootShortcut, BootWidget,
    DASHBOARD_REFRESH_DEFAULT, DashboardLayout, Level, Principal,
};
use sea_orm::DatabaseConnection;

use crate::dispatcher;
use crate::http::Projection;
use crate::menu;
use crate::meta;
use crate::registry::Registry;

pub(crate) const PLATFORM_BRAND: &str = "keel.brand";
pub(crate) const PLATFORM_HUE: u16 = 264;
pub(crate) const PLATFORM_CHROMA: f64 = 0.18;
pub(crate) const EFFECTIVE_LOGO: &str = "/brand/logo.svg";
pub(crate) const EFFECTIVE_MARK: &str = "/brand/mark.svg";

pub(crate) fn platform_brand() -> BootBrand {
    BootBrand {
        name: PLATFORM_BRAND.to_owned(),
        logo: None,
        mark: Some(EFFECTIVE_MARK.to_owned()),
        hue: PLATFORM_HUE,
        chroma: PLATFORM_CHROMA,
    }
}

pub(crate) fn leading(products: &[&'static ProductManifest]) -> Option<&'static ProductManifest> {
    let companions_alone = products.iter().all(|product| product.companion);
    let candidates: Vec<&'static ProductManifest> = products
        .iter()
        .copied()
        .filter(|product| companions_alone || !product.companion)
        .collect();
    let mut mains = candidates.iter().copied().filter(|main| {
        candidates.iter().all(|other| {
            other.id == main.id || main.bridges.iter().any(|bridge| bridge.to == other.id)
        })
    });
    match (mains.next(), mains.next()) {
        (Some(main), None) => Some(main),
        _ => None,
    }
}

pub(crate) fn brand(registry: &Registry) -> BootBrand {
    match leading(registry.products()) {
        Some(main) => BootBrand {
            name: main.name.to_owned(),
            logo: Some(EFFECTIVE_LOGO.to_owned()),
            mark: main.mark().map(|_| EFFECTIVE_MARK.to_owned()),
            hue: main.brand.hue,
            chroma: main.brand.chroma,
        },
        None => platform_brand(),
    }
}

pub(crate) fn apply(brand: &mut BootBrand, patch: &ManifestPatch) {
    if let Some(name) = &patch.name {
        brand.name = name.clone();
    }
    if patch.logo.is_some() {
        brand.logo = Some(EFFECTIVE_LOGO.to_owned());
        brand.mark = None;
    }
    if let Some(hue) = patch.hue {
        brand.hue = hue;
    }
    if let Some(chroma) = patch.chroma {
        brand.chroma = chroma;
    }
}

pub(crate) async fn patch(
    registry: &Registry,
    db: &DatabaseConnection,
    host: Option<&str>,
) -> Result<Option<ManifestPatch>, KeelError> {
    let (Some(host), Some(source)) = (host, registry.services().get::<dyn ManifestSource>()) else {
        return Ok(None);
    };
    source.patch(host, &Db::from_connection(db.clone())).await
}

pub(crate) fn product_brand(manifest: &ProductManifest) -> BootBrand {
    BootBrand {
        name: manifest.name.to_owned(),
        logo: Some(format!("/brand/{}/logo.svg", manifest.id)),
        mark: manifest
            .mark()
            .map(|_| format!("/brand/{}/mark.svg", manifest.id)),
        hue: manifest.brand.hue,
        chroma: manifest.brand.chroma,
    }
}

pub(crate) fn products(registry: &Registry) -> Vec<BootProduct> {
    registry
        .products()
        .iter()
        .map(|manifest| BootProduct {
            id: manifest.id.to_owned(),
            name: manifest.name.to_owned(),
            brand: product_brand(manifest),
        })
        .collect()
}

pub(crate) fn views(registry: &Registry, principal: &Principal) -> Vec<String> {
    let projection = Projection::new(registry, principal);
    registry
        .views()
        .filter(|view| projection.admits_view(view).is_ok())
        .map(|view| view.name().to_owned())
        .collect()
}

pub(crate) fn dashboard(
    registry: &Registry,
    principal: &Principal,
    layout: &DashboardLayout,
) -> Vec<BootWidget> {
    arrange(admitted(registry, principal), layout)
}

fn admitted(registry: &Registry, principal: &Principal) -> Vec<BootWidget> {
    let projection = Projection::new(registry, principal);
    let mut admitted: Vec<(i32, BootWidget)> = registry
        .contributions()
        .of::<DashboardWidget>()
        .filter(|widget| {
            widget
                .level_value()
                .is_none_or(|level| principal.level >= level)
                && registry
                    .function(widget.func())
                    .is_some_and(|function| projection.admit(function).is_ok())
        })
        .map(|widget| {
            (
                widget.order_value(),
                BootWidget {
                    kind: widget.kind(),
                    func: widget.func().to_owned(),
                    title: widget.title_value().map(str::to_owned),
                    limit: widget.limit_value(),
                    query: widget.query_value().cloned(),
                    headerless: widget.headerless_value(),
                    aside: widget.aside_value(),
                    stacked: widget.stacked_value(),
                    columns: widget.columns_value().to_vec(),
                    row_action: widget.row_action_value().map(str::to_owned),
                    hidden: false,
                    screen: widget
                        .screen_value()
                        .filter(|screen| opens(registry, &projection, screen))
                        .map(str::to_owned),
                    collapsed: false,
                },
            )
        })
        .collect();
    admitted.sort_by_key(|(order, _)| *order);
    admitted.into_iter().map(|(_, widget)| widget).collect()
}

fn opens(registry: &Registry, projection: &Projection, screen: &str) -> bool {
    registry
        .function(screen)
        .is_some_and(|function| projection.admit(function).is_ok())
        || registry
            .views()
            .any(|view| view.name() == screen && projection.admits_view(view).is_ok())
}

pub(crate) fn shortcuts(
    registry: &Registry,
    principal: &Principal,
    layout: &DashboardLayout,
) -> Vec<BootShortcut> {
    let projection = Projection::new(registry, principal);
    let mut admitted: Vec<&DashboardShortcut> = registry
        .contributions()
        .of::<DashboardShortcut>()
        .filter(|shortcut| opens(registry, &projection, shortcut.screen()))
        .collect();
    admitted.sort_by_key(|shortcut| shortcut.order_value());
    admitted
        .into_iter()
        .map(|shortcut| BootShortcut {
            screen: shortcut.screen().to_owned(),
            label: shortcut.label().to_owned(),
            icon: shortcut.icon().to_owned(),
            badge: shortcut
                .badge_value()
                .filter(|func| {
                    registry
                        .function(func)
                        .is_some_and(|function| projection.admit(function).is_ok())
                })
                .map(str::to_owned),
            hidden: layout
                .shortcuts_hidden
                .iter()
                .any(|screen| screen == shortcut.screen()),
        })
        .collect()
}

fn arrange(mut widgets: Vec<BootWidget>, layout: &DashboardLayout) -> Vec<BootWidget> {
    let rank = |widget: &BootWidget| {
        layout
            .order
            .iter()
            .position(|func| *func == widget.func)
            .unwrap_or(layout.order.len())
    };
    widgets.sort_by_key(rank);
    for widget in &mut widgets {
        widget.hidden = layout.hidden.contains(&widget.func);
        widget.collapsed = layout.collapsed.contains(&widget.func);
        if let Some(aside) = &layout.aside {
            widget.aside = aside.contains(&widget.func);
        }
    }
    widgets
}

pub(crate) async fn layout(
    registry: &Registry,
    db: &DatabaseConnection,
    principal: &Principal,
) -> Result<DashboardLayout, KeelError> {
    if principal.level == Level::Guest || principal.level >= Level::Owner {
        return Ok(DashboardLayout::default());
    }
    let Some(source) = registry.services().get::<dyn PreferenceSource>() else {
        return Ok(DashboardLayout::default());
    };
    Ok(source
        .dashboard(principal.id, &Db::from_connection(db.clone()))
        .await?
        .unwrap_or_default())
}

pub(crate) async fn problems(
    registry: &Registry,
    db: &DatabaseConnection,
    principal: &Principal,
) -> Result<Option<BootProblems>, KeelError> {
    let Some(counter) = registry.services().get::<dyn ProblemCounter>() else {
        return Ok(None);
    };
    counter
        .counts(principal, &Db::from_connection(db.clone()))
        .await
        .map(Some)
}

pub(crate) fn principal(
    principal: &Principal,
    totp: bool,
    tz: Option<Tz>,
) -> Result<Option<BootPrincipal>, KeelError> {
    let Some(meta) = dispatcher::meta_principal(principal)? else {
        return Ok(None);
    };
    Ok(Some(BootPrincipal {
        id: meta.id,
        login: meta.login,
        level: meta.level,
        account: meta.account,
        actor: meta.actor,
        lang: principal.lang.clone(),
        tz: tz.map(|tz| tz.name().to_owned()),
        totp,
    }))
}

pub(crate) async fn second_factor(
    registry: &Registry,
    db: &DatabaseConnection,
    principal: &Principal,
) -> Result<bool, KeelError> {
    if principal.level == Level::Guest || principal.level >= Level::Owner {
        return Ok(false);
    }
    match registry.services().get::<dyn SecondFactorSource>() {
        Some(source) => {
            source
                .enrolled(principal.id, &Db::from_connection(db.clone()))
                .await
        }
        None => Ok(false),
    }
}

pub(crate) async fn payload(
    registry: &Registry,
    db: &DatabaseConnection,
    principal: &Principal,
    tz: Option<Tz>,
    host: Option<&str>,
) -> Result<Boot, KeelError> {
    let meta = meta::version(registry, db, principal).await?;
    let totp = second_factor(registry, db, principal).await?;
    let problems = problems(registry, db, principal).await?;
    let layout = layout(registry, db, principal).await?;
    let mut brand = brand(registry);
    if let Some(patch) = patch(registry, db, host).await? {
        apply(&mut brand, &patch);
    }
    let dashboard = dashboard(registry, principal, &layout);
    let shortcuts = shortcuts(registry, principal, &layout);
    let dashboard_refresh = (!dashboard.is_empty() || !shortcuts.is_empty())
        .then(|| layout.refresh.unwrap_or(DASHBOARD_REFRESH_DEFAULT));
    Ok(Boot {
        keel: registry.platform().clone(),
        products: products(registry),
        brand,
        principal: self::principal(principal, totp, tz)?,
        menu: menu::project(registry, principal),
        dashboard,
        shortcuts,
        dashboard_refresh,
        dashboard_aside: layout.aside,
        views: views(registry, principal),
        meta,
        problems,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use keel_sdk::{Brand, Bridge, LevelLabels, ModuleDef, Registrar};
    use keel_types::{ErrorCode, Id, Level, Scope, Via, WidgetKind};
    use serde_json::json;

    use super::*;

    static LINK: ModuleDef = ModuleDef {
        id: "link",
        version: "0.1.0",
        sdk: keel_sdk::VERSION,
        requires: &[],
        migrations: None,
        init: no_init,
    };

    static TO_B: [Bridge; 1] = [Bridge {
        to: "b",
        local: &LINK,
        remote: &LINK,
        remote_needs_peer: true,
    }];

    static TO_B_AND_C: [Bridge; 2] = [
        Bridge {
            to: "b",
            local: &LINK,
            remote: &LINK,
            remote_needs_peer: true,
        },
        Bridge {
            to: "c",
            local: &LINK,
            remote: &LINK,
            remote_needs_peer: true,
        },
    ];

    fn no_init(_: &mut Registrar) -> keel_sdk::Result<()> {
        Ok(())
    }

    fn product(id: &'static str, bridges: &'static [Bridge]) -> &'static ProductManifest {
        Box::leak(Box::new(ProductManifest {
            id,
            name: id,
            version: "0.1.0",
            api: keel_types::DESCRIPTOR_VERSION,
            brand: Brand {
                logo: "",
                hue: 0,
                chroma: 0.0,
            },
            modules: &[],
            companion: false,
            bridges,
            menu: &[],
            levels: LevelLabels {
                labels: &[],
                disabled: &[],
            },
            account_kinds: &[],
            i18n: &[],
            assets: &[],
            setup: None,
        }))
    }

    fn companion(id: &'static str) -> &'static ProductManifest {
        Box::leak(Box::new(ProductManifest {
            companion: true,
            ..*product(id, &[])
        }))
    }

    fn someone(level: Level) -> Principal {
        Principal {
            id: "01J9Q3W6B1R8N5X2K4T7M0V9A1".parse().unwrap(),
            login: "alice".into(),
            level,
            account_id: Id::ROOT_ACCOUNT,
            role: "owner".into(),
            actor: None,
            scope: Scope::Full,
            assistant: None,
            via: Via::Http,
            external_id: None,
            origin: None,
            lang: "ru".into(),
            grants: BTreeMap::new(),
        }
    }

    #[test]
    fn a_guest_has_no_boot_principal_and_a_user_carries_the_account_and_language() {
        assert!(
            principal(&someone(Level::Guest), false, None)
                .unwrap()
                .is_none()
        );
        let user = principal(&someone(Level::User), false, None)
            .unwrap()
            .unwrap();
        assert_eq!(user.login, "alice");
        assert_eq!(user.account, Id::ROOT_ACCOUNT);
        assert_eq!(user.lang, "ru");
        assert!(user.actor.is_none());
        assert!(user.tz.is_none());
        assert!(!user.totp);
        let zoned = principal(&someone(Level::User), true, Some(chrono_tz::Asia::Tokyo))
            .unwrap()
            .unwrap();
        assert!(zoned.totp);
        assert_eq!(zoned.tz.as_deref(), Some("Asia/Tokyo"));
        let brand = platform_brand();
        assert_eq!(brand.name, PLATFORM_BRAND);
        assert!(brand.logo.is_none());
    }

    #[test]
    fn a_patch_replaces_only_the_members_it_carries_and_a_logo_points_at_the_effective_route() {
        let mut brand = platform_brand();
        apply(&mut brand, &ManifestPatch::default());
        assert_eq!(brand, platform_brand());
        apply(
            &mut brand,
            &ManifestPatch {
                name: Some("Panel Example".into()),
                hue: Some(12),
                ..ManifestPatch::default()
            },
        );
        assert_eq!(brand.name, "Panel Example");
        assert_eq!(brand.hue, 12);
        assert_eq!(brand.chroma, PLATFORM_CHROMA);
        assert!(brand.logo.is_none());
        assert_eq!(brand.mark.as_deref(), Some(EFFECTIVE_MARK));
        apply(
            &mut brand,
            &ManifestPatch {
                logo: Some("<svg/>".into()),
                chroma: Some(0.3),
                ..ManifestPatch::default()
            },
        );
        assert_eq!(brand.logo.as_deref(), Some(EFFECTIVE_LOGO));
        assert!(brand.mark.is_none());
        assert_eq!(brand.chroma, 0.3);
        assert_eq!(brand.name, "Panel Example");
        assert!(ManifestPatch::default().is_empty());
    }

    fn widget(kind: WidgetKind, func: &str) -> BootWidget {
        BootWidget {
            kind,
            func: func.into(),
            title: None,
            limit: None,
            query: None,
            screen: None,
            headerless: false,
            aside: false,
            stacked: false,
            columns: Vec::new(),
            row_action: None,
            hidden: false,
            collapsed: false,
        }
    }

    #[test]
    fn the_layout_puts_its_named_widgets_first_keeps_the_rest_in_registry_order_and_flags_the_hidden()
     {
        let registered = vec![
            widget(WidgetKind::List, "notify.problem.list"),
            widget(WidgetKind::Stat, "keel.widget.accounts"),
            widget(WidgetKind::Stat, "dns.widget.zones"),
            widget(WidgetKind::Stat, "dns.widget.records"),
        ];
        assert_eq!(
            arrange(registered.clone(), &DashboardLayout::default()),
            registered
        );
        let arranged = arrange(
            registered,
            &DashboardLayout {
                order: vec![
                    "dns.widget.zones".into(),
                    "gone.widget".into(),
                    "notify.problem.list".into(),
                ],
                hidden: vec!["notify.problem.list".into(), "gone.widget".into()],
                collapsed: vec!["keel.widget.accounts".into()],
                ..DashboardLayout::default()
            },
        );
        let named: Vec<(&str, bool, bool)> = arranged
            .iter()
            .map(|widget| (widget.func.as_str(), widget.hidden, widget.collapsed))
            .collect();
        assert_eq!(
            named,
            [
                ("dns.widget.zones", false, false),
                ("notify.problem.list", true, false),
                ("keel.widget.accounts", false, true),
                ("dns.widget.records", false, false),
            ]
        );
    }

    #[test]
    fn a_saved_aside_decides_the_column_of_every_card_and_an_absent_one_leaves_the_flags() {
        let mut flagged = widget(WidgetKind::List, "notify.problem.list");
        flagged.aside = true;
        let registered = vec![flagged, widget(WidgetKind::Props, "update.about")];
        let asides = |layout: &DashboardLayout| -> Vec<(String, bool)> {
            arrange(registered.clone(), layout)
                .into_iter()
                .map(|widget| (widget.func, widget.aside))
                .collect()
        };
        assert_eq!(
            asides(&DashboardLayout::default()),
            [
                ("notify.problem.list".to_owned(), true),
                ("update.about".to_owned(), false)
            ]
        );
        assert_eq!(
            asides(&DashboardLayout {
                aside: Some(vec!["update.about".into(), "gone.widget".into()]),
                ..DashboardLayout::default()
            }),
            [
                ("notify.problem.list".to_owned(), false),
                ("update.about".to_owned(), true)
            ]
        );
        assert_eq!(
            asides(&DashboardLayout {
                aside: Some(Vec::new()),
                ..DashboardLayout::default()
            }),
            [
                ("notify.problem.list".to_owned(), false),
                ("update.about".to_owned(), false)
            ]
        );
    }

    #[test]
    fn the_leading_product_is_the_only_one_or_the_one_that_bridges_every_other() {
        let a = product("a", &TO_B_AND_C);
        let b = product("b", &[]);
        let c = product("c", &[]);
        assert_eq!(leading(&[a]).map(|main| main.id), Some("a"));
        assert_eq!(leading(&[b, a, c]).map(|main| main.id), Some("a"));
        assert!(leading(&[product("a", &TO_B), b, c]).is_none());
        assert!(leading(&[b, c]).is_none());
        assert!(leading(&[]).is_none());
    }

    #[test]
    fn a_companion_leads_only_an_installation_without_another_product() {
        let a = product("a", &TO_B);
        let b = product("b", &[]);
        let c = product("c", &[]);
        let x = companion("x");
        let y = companion("y");
        assert_eq!(leading(&[a, b, x, y]).map(|main| main.id), Some("a"));
        assert_eq!(leading(&[x, b]).map(|main| main.id), Some("b"));
        assert_eq!(leading(&[x]).map(|main| main.id), Some("x"));
        assert!(leading(&[x, y]).is_none());
        assert!(leading(&[b, c, x]).is_none());
        assert_eq!(leading(&[a, b]).map(|main| main.id), Some("a"));
    }

    #[test]
    fn an_actor_that_arrived_without_delegation_is_an_internal_error_not_a_guest() {
        let mut user = someone(Level::User);
        user.actor = Some(Box::new(someone(Level::Admin)));
        let error = principal(&user, false, None).unwrap_err();
        assert_eq!(error.code(), ErrorCode::Internal);
        assert_eq!(error.key(), "keel.error.actor_not_delegated");
        assert_eq!(error.params()["via"], json!("http"));
    }
}
