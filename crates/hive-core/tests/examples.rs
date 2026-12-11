//! The files under `examples/` (referenced by the README) must stay valid.

use std::path::Path;

use hive_core::inventory::Inventory;
use hive_core::layers::Layers;
use hive_core::{Band, ChannelSetting};

#[test]
fn example_inventory_and_layers_resolve() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");
    let inv = Inventory::load(&root.join("inventory.yaml")).unwrap();
    let layers = Layers::load(&root.join("config")).unwrap();
    assert_eq!(inv.devices.len(), 2);
    for d in &inv.devices {
        let groups = inv.groups_of(d);
        assert_eq!(groups, vec!["maison", "etages"]);
        let c = layers.resolve(&d.name, &groups).unwrap();
        assert_eq!(c.hostname.as_deref(), Some(d.name.as_str()));
        assert_eq!(c.radios[&Band::Ghz5].dfs, Some(true));
        assert!(matches!(c.radios[&Band::Ghz5].channel, Some(ChannelSetting::Fixed(_))));
    }
}
