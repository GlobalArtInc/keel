mod access;
pub mod api;
mod audience;
mod catalog;
mod config;
mod copy;
mod delivery;
mod functions;
mod image;
mod listing;
mod outside;
mod problems;
mod record;
mod refresh;
mod shelf;
mod stray;
mod sums;
mod sweep;
mod task;
mod viewer;

use keel::prelude::*;
use keel_vm_nodes::api::AfterPoll;

use access::StoredImages;
use api::{Delivery, Images};
use catalog::Catalog;
use config::ImageConfig;
use delivery::StoredDelivery;
use sweep::Sweeper;

static MIGRATIONS: migrator::Migrations =
    migrator::embed!("$CARGO_MANIFEST_DIR/migrations").table("keel_migration_vm_image");

pub static MODULE: ModuleDef = ModuleDef {
    id: "vm_image",
    version: env!("CARGO_PKG_VERSION"),
    sdk: VERSION,
    requires: &["vm_node", "cron", "notify", "task"],
    migrations: Some(&MIGRATIONS),
    init,
};

fn init(r: &mut Registrar) -> Result<()> {
    let images = Arc::new(StoredImages::default());
    let delivery = Arc::new(StoredDelivery::default());
    let sweeper = Arc::new(Sweeper::new(Arc::clone(&delivery)));
    let attached = (Arc::clone(&images), Arc::clone(&delivery));
    let tended = Arc::clone(&delivery);
    let catalog = Arc::new(Catalog::load()?);
    let shipped = Arc::clone(&catalog);
    r.provide::<dyn Images>(Arc::clone(&images) as Arc<dyn Images>)
        .provide::<dyn Delivery>(Arc::clone(&delivery) as Arc<dyn Delivery>)
        .contribute(ConfigSection::new::<ImageConfig>(config::SECTION))
        .contribute(shelf::hold())
        .contribute(problems::source(Arc::clone(&delivery)))
        .contribute(AfterPoll::new("vm.image", move |polled| {
            let delivery = Arc::clone(&tended);
            async move { task::look(&delivery, polled.node).await }
        }))
        .contribute(AfterPoll::new("vm.image.stray", move |polled| {
            let sweeper = Arc::clone(&sweeper);
            async move { sweeper.look(&polled).await }
        }))
        .function(listing::list(Arc::clone(&images)))
        .function(listing::options(images))
        .function(functions::get())
        .function(functions::add(Arc::clone(&catalog)))
        .function(functions::edit())
        .function(functions::delete())
        .function(refresh::refresh(Arc::clone(&delivery)))
        .function(refresh::retry())
        .function(refresh::learn())
        .function(record::change())
        .function(sweep::change())
        .function(task::distribute(delivery))
        .function(task::tend())
        .function(catalog::list(Arc::clone(&catalog)))
        .function(catalog::options(catalog))
        .section(MenuSection::new("vm/machines/images", "vm.image.menu.images", "layers").order(30))
        .menu(
            MenuNode::new("vm/machines/images/list", "vm.image.list")
                .icon("layers")
                .order(10),
        )
        .menu(
            MenuNode::new("vm/machines/images/catalog", "vm.image.catalog.list")
                .icon("book-open")
                .order(20),
        )
        .i18n("en", include_str!("../i18n/en.json"))
        .i18n("ru", include_str!("../i18n/ru.json"))
        .attach(move |ctx| async move {
            let (images, delivery) = attached;
            images.attach(&ctx)?;
            delivery.attach(&ctx, shipped)
        });
    Ok(())
}
