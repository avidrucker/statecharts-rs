//! A payment with retries and a timeout. Run with `cargo run --example payment_flow`.

use std::time::Duration;

use statecharts::*;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let chart = statechart()
        .data("attempts", 0)
        .child(state("cart").on("checkout", "charging"))
        .child(
            state("charging")
                .on_entry(assign("attempts", expr(|c| c.get_i64("attempts").unwrap_or(0) + 1)))
                .send_after("give-up", Duration::from_secs(30), "timeout")
                .on("approved", "paid")
                .on("declined timeout", "retry?"),
        )
        .child(
            state("retry?")
                .transition(
                    eventless()
                        .target("charging")
                        .when(|c| c.get_i64("attempts") < Some(3))
                        .label("attempts < 3"),
                )
                .transition(eventless().target("failed")),
        )
        .child(final_state("paid"))
        .child(final_state("failed"))
        .build()?;
    println!("{}", chart.to_mermaid());

    let clock = ManualClock::new();
    let mut s = Session::builder(chart).clock(clock.clone()).start()?;
    let show = |what: &str, s: &Session| {
        println!("{what:<18} {:?}, attempt {}", s.configuration(), s.data()["attempts"]);
    };
    s.send("checkout")?;
    show("checkout", &s);
    s.send("declined")?;
    show("declined", &s);
    clock.advance(Duration::from_secs(30));
    s.tick()?;
    show("30 seconds pass", &s);
    s.send("approved")?;
    show("approved", &s);
    Ok(())
}
