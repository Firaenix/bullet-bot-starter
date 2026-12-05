use wit_component::{DecodedWasm, WitPrinter, decode};
use wit_parser::{InterfaceId, Resolve, WorldItem};

fn adapter(resolve: &Resolve, id: InterfaceId) -> Result<String, Box<dyn std::error::Error>> {
    let mut printer = WitPrinter::default();
    printer.emit_docs(false);
    printer.print_interface(resolve, id)?;
    Ok(printer.output.to_string())
}

#[test]
fn the_signal_template_exports_the_frozen_world() -> Result<(), Box<dyn std::error::Error>> {
    let Some(path) = std::env::var_os("BB_SIGNAL_COMPONENT") else { return Ok(()) };
    let bytes = std::fs::read(path)?;
    let DecodedWasm::Component(component, world) = decode(&bytes)? else {
        return Err("expected a compiled component".into());
    };
    let mut frozen = Resolve::default();
    let pkg = frozen.push_str("signal.wit", include_str!("../wit/signal.wit"))?;
    let expected = *frozen.packages[pkg].interfaces.get("adapter").ok_or("missing WIT adapter")?;
    let exported = component.worlds[world]
        .exports
        .values()
        .find_map(|item| match item {
            WorldItem::Interface { id, .. }
                if component.id_of(*id).as_deref() == frozen.id_of(expected).as_deref() =>
            {
                Some(*id)
            }
            _ => None,
        })
        .ok_or("missing top-level bb:signal/adapter@0.1.0 export")?;
    assert_eq!(adapter(&component, exported)?, adapter(&frozen, expected)?);
    Ok(())
}
