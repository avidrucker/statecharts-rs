//! The SCXML loader: features the W3C suite does not reach, and refusals.
#![cfg(feature = "scxml")]

use statecharts::scxml::{from_file, from_str, LoadError};
use statecharts::{json, Session};

fn doc(body: &str) -> String {
    format!("<scxml xmlns=\"http://www.w3.org/2005/07/scxml\" version=\"1.0\">{body}</scxml>")
}

/// Rule: W3C SCXML 5.3, 5.8: <data> MAY hold its value as content (JSON, or text with its
///   whitespace normalized); a top-level <script> MUST run at start, and a <script> in a
///   transition when it is taken.
/// Given: data list = [1, 2], words = "  two\n words " as text, none empty; a top-level script
///   total = list[0] + list[1]; a transition on add that adds _event.data.n and sets last.
/// When: add is sent with n = 4.
/// Then: the data is {list: [1, 2], words: "two words", none: null, total: 7, last: "add"}.
/// Kind: standard
/// Catches: content data read as raw text, or scripts skipped.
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

/// Rule: src/scxml.rs: from_str MUST refuse a DTD (Xml), a root other than <scxml>, a <raise>
///   without event, an unknown transition type or history type, nesting 500 deep (Invalid),
///   unknown elements and <data src> without a base directory (Unsupported), and a document
///   without states (Chart).
/// Given: one document for each of those.
/// When: from_str loads each.
/// Then: each gives the LoadError variant named.
/// Kind: project
/// Catches: a loader that accepts a document it cannot run, or reports the wrong kind of error.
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

/// Rule: src/scxml.rs: <data src> MUST be read only from the chart's directory and below; a
///   path that leaves it, or an absolute path, MUST be refused.
/// Given: inner/c.scxml, with inner/ok.txt holding {"a": 1} and secret.txt one level up.
/// When: the chart loads src file:ok.txt, file:../secret.txt, the absolute path of secret.txt,
///   and file:missing.txt.
/// Then: ok.txt gives x = {a: 1}; the next two give Invalid; missing.txt gives Io.
/// Kind: project
/// Catches: a src that reads any file on the machine.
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

/// Rule: W3C SCXML 3.13. The SCXML loader MUST keep a transition's place in document order,
///   also when it is written after a child state.
/// Given: parallel p with r1, then r2 (its transition on e appends "r2 "), then p's own
///   transition on e (appends "p ").
/// When: e is sent.
/// Then: t is "r2 p ".
/// Kind: standard
/// Catches: a loader that puts a state's transitions before its children.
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
