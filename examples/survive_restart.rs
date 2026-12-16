//! Store a session, "restart", and continue, with its timer and child chart intact.
//! Run with `cargo run --example survive_restart`.

use std::time::Duration;

use statecharts::*;

fn build() -> Result<Chart, ChartError> {
    let review = statechart()
        .child(state("pending").on("approve", "approved"))
        .child(final_state("approved").done_data(json!({"by": "alice"})))
        .build()?;
    statechart()
        .data("by", Value::Null)
        .child(
            state("in review")
                .invoke(Invoke::chart(review).id("review"))
                .transition(on("approve").run(send("approve").target("#_review")))
                .transition(
                    on("done.invoke.review")
                        .target("cooling off")
                        .run(assign("by", expr(|c| c.event_data("by").cloned()))),
                ),
        )
        .child(
            state("cooling off")
                .send_after("wait", Duration::from_millis(200), "elapsed")
                .on("elapsed", "published"),
        )
        .child(final_state("published"))
        .build()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let stored = {
        let mut s = Session::start(build()?)?;
        s.send("approve")?;
        println!("before: {:?}", s.configuration());
        serde_json::to_string_pretty(&s.snapshot())?
    };
    println!("stored: {} bytes of JSON", stored.len());

    let mut s = Session::builder(build()?).restore::<MemoryQueue>(serde_json::from_str(&stored)?);
    s.run_until_idle()?;
    println!("after:  {:?}, approved by {}", s.configuration(), s.data()["by"]);
    Ok(())
}
