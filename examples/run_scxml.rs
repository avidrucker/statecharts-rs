//! Run an SCXML file:
//! `cargo run --example run_scxml -- examples/traffic_light.scxml [event ...]`

#[cfg(feature = "scxml")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use statecharts::{scxml, Effect, Machine, Session};
    use std::{path::Path, sync::Arc};

    let mut args = std::env::args().skip(1);
    let path = args.next().ok_or("usage: run_scxml FILE [EVENT ...]")?;
    let dir = Path::new(&path).parent().unwrap_or(Path::new(".")).to_path_buf();
    let machine = Machine::new(scxml::from_file(&path)?).with_chart_loader(scxml::file_loader(dir));
    let mut s = Session::builder(Arc::new(machine))
        .on_effect(|e| {
            if let Effect::Log { label, value, .. } = e {
                println!("{}: {value}", label.as_deref().unwrap_or("log"));
            }
        })
        .start()?;
    for event in args {
        s.send(event)?;
    }
    s.run_until_idle()?;
    println!("ended in {:?}", s.configuration());
    Ok(())
}

#[cfg(not(feature = "scxml"))]
fn main() {
    eprintln!("this example needs the scxml feature");
}
