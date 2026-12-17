//! The SCXML loader: features the W3C suite does not reach, and refusals.
#![cfg(feature = "scxml")]

use statecharts::scxml::{from_file, from_str, LoadError};
use statecharts::{json, Session};

fn doc(body: &str) -> String {
    format!("<scxml xmlns=\"http://www.w3.org/2005/07/scxml\" version=\"1.0\">{body}</scxml>")
}

#[test]
fn inline_data_and_scripts() {
    let xml = doc("<datamodel>
            <data id='list'>[1, 2]</data>
            <data id='words'>  two
                words </data>
            <data id='none'/>
        </datamodel>
        <script>var total = list[0] + list[1]</script>
        <state id='a'>
            <transition event='add'><script>total += _event.data.n; last = 'add'</script></transition>
        </state>");
    let mut s = Session::start(from_str(&xml).unwrap()).unwrap();
    s.send(statecharts::Event::new("add").with_data(json!({"n": 4}))).unwrap();
    let want =
        json!({"list": [1, 2], "words": "two words", "none": null, "total": 7, "last": "add"});
    assert_eq!(json!(s.data()), want);
}

#[test]
fn bad_documents_are_refused() {
    let dtd = "<!DOCTYPE x [<!ENTITY a \"aaaa\">]><scxml><state id='&a;'/></scxml>";
    assert!(matches!(from_str(dtd), Err(LoadError::Xml(_))));
    assert!(matches!(from_str("<html/>"), Err(LoadError::Invalid(_))));
    let invalid = |body: &str| {
        assert!(matches!(from_str(&doc(body)), Err(LoadError::Invalid(_))), "{body}");
    };
    invalid("<state id='a'><onentry><raise/></onentry></state>");
    invalid("<state id='a'><transition type='sideways' target='a'/></state>");
    invalid("<state id='a'><history type='medium'/></state>");
    invalid(&format!("{}{}", "<state>".repeat(500), "</state>".repeat(500)));
    for body in [
        "<state><onentry><custom/></onentry></state>",
        "<datamodel><data id='x' src='file:x'/></datamodel>",
    ] {
        assert!(matches!(from_str(&doc(body)), Err(LoadError::Unsupported(_))), "{body}");
    }
    assert!(matches!(from_str(&doc("")), Err(LoadError::Chart(_))));
}

#[test]
fn files_outside_the_directory_are_refused() {
    let dir = std::env::temp_dir().join(format!("statecharts-test-{}", std::process::id()));
    let inner = dir.join("inner");
    std::fs::create_dir_all(&inner).unwrap();
    std::fs::write(dir.join("secret.txt"), "secret").unwrap();
    std::fs::write(inner.join("ok.txt"), "{\"a\": 1}").unwrap();
    let load = |src: &str| {
        let body = format!("<datamodel><data id='x' src='{src}'/></datamodel><state id='a'/>");
        std::fs::write(inner.join("c.scxml"), doc(&body)).unwrap();
        from_file(inner.join("c.scxml"))
    };
    let s = Session::start(load("file:ok.txt").unwrap()).unwrap();
    assert_eq!(s.data()["x"], json!({"a": 1}));
    let absolute = dir.join("secret.txt");
    for src in ["file:../secret.txt", absolute.to_str().unwrap()] {
        assert!(matches!(load(src), Err(LoadError::Invalid(_))), "{src}");
    }
    assert!(matches!(load("file:missing.txt"), Err(LoadError::Io(..))));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_transition_after_a_child_state_keeps_its_place() {
    let record = |tag: &str| {
        format!("<transition event='e'><assign location='t' expr=\"t + '{tag} '\"/></transition>")
    };
    let xml = doc(&format!(
        "<datamodel><data id='t' expr=\"''\"/></datamodel>
        <parallel id='p'><state id='r1'/><state id='r2'>{}</state>{}</parallel>",
        record("r2"),
        record("p")
    ));
    let mut s = Session::start(from_str(&xml).unwrap()).unwrap();
    s.send("e").unwrap();
    assert_eq!(s.data()["t"], "r2 p ");
}
