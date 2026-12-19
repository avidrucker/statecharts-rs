//! The data model: locations, operations and the storage seam.

use std::borrow::Cow;

use serde_json::{Map, Value};

use crate::expr::ExecError;

/// The store held in working memory.
pub type Data = Map<String, Value>;

/// A change to the data model, returned by script actions.
#[derive(Clone, Debug, PartialEq)]
pub enum Op {
    /// Set a location, creating intermediate objects as needed.
    Assign(String, Value),
    /// Remove a location. Removing something absent is not an error.
    Delete(String),
}

impl Op {
    /// `Op::Assign` with conversions.
    pub fn assign(location: impl Into<String>, value: impl Into<Value>) -> Self {
        Op::Assign(location.into(), value.into())
    }

    /// `Op::Delete` with conversions.
    pub fn delete(location: impl Into<String>) -> Self {
        Op::Delete(location.into())
    }

    /// The location this operation touches.
    pub fn location(&self) -> &str {
        match self {
            Op::Assign(l, _) | Op::Delete(l) => l,
        }
    }
}

/// The storage seam. Implement it to validate writes, or to present the store to
/// expressions in another shape (aliases, normalized entities and so on).
pub trait DataModel: Send + Sync {
    /// The data that guards and actions see.
    fn view<'a>(&self, store: &'a Data) -> Cow<'a, Data> {
        Cow::Borrowed(store)
    }

    /// Read a location.
    fn get(&self, store: &Data, location: &str) -> Option<Value> {
        get_path(store, location).cloned()
    }

    /// Apply one operation.
    fn apply(&self, store: &mut Data, op: &Op) -> Result<(), ExecError>;
}

/// The default model: one flat map per session, addressed by path
/// (`count`, `user.name`, `items[0].qty`).
#[derive(Clone, Copy, Debug, Default)]
pub struct FlatDataModel;

impl DataModel for FlatDataModel {
    fn apply(&self, store: &mut Data, op: &Op) -> Result<(), ExecError> {
        match op {
            Op::Assign(location, value) => set_path(store, location, value.clone()),
            Op::Delete(location) => delete_path(store, location),
        }
    }
}

#[derive(Debug, PartialEq)]
enum Segment<'a> {
    Key(Cow<'a, str>),
    Index(usize),
}

pub(crate) fn is_identifier(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with(|c: char| c.is_ascii_digit())
        && s.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '$' | '-'))
}

/// Splits `user.tags[0]` or `o["a.b"]` into keys and indexes. A key in brackets is a JSON
/// string, so it may hold any character, a dot too.
fn parse_path(location: &str) -> Result<Vec<Segment<'_>>, ExecError> {
    let bad = || ExecError::new(format!("invalid location {location:?}"));
    let name_end = |s: &str| s.find(['.', '[']).unwrap_or(s.len());
    let mut out = Vec::new();
    let mut rest = location;
    let mut expect_name = true;
    while expect_name || !rest.is_empty() {
        if expect_name {
            let (key, after) = rest.split_at(name_end(rest));
            if !is_identifier(key) {
                return Err(bad());
            }
            out.push(Segment::Key(Cow::Borrowed(key)));
            rest = after;
            expect_name = false;
        } else if let Some(after) = rest.strip_prefix('.') {
            rest = after;
            expect_name = true;
        } else if let Some(inner) = rest.strip_prefix("[\"") {
            // The closing quote is the first one that no backslash escapes.
            let mut end = None;
            let mut escaped = false;
            for (i, c) in inner.char_indices() {
                match c {
                    _ if escaped => escaped = false,
                    '\\' => escaped = true,
                    '"' => {
                        end = Some(i);
                        break;
                    }
                    _ => {}
                }
            }
            let end = end.ok_or_else(bad)?;
            let key: String = serde_json::from_str(&rest[1..end + 3]).map_err(|_| bad())?;
            out.push(Segment::Key(Cow::Owned(key)));
            rest = inner[end + 1..].strip_prefix(']').ok_or_else(bad)?;
        } else if let Some(inner) = rest.strip_prefix('[') {
            let close = inner.find(']').ok_or_else(bad)?;
            out.push(Segment::Index(inner[..close].parse().map_err(|_| bad())?));
            rest = &inner[close + 1..];
        } else {
            return Err(bad());
        }
    }
    Ok(out)
}

/// The top-level key of a location.
pub(crate) fn root_key(location: &str) -> &str {
    &location[..location.find(['.', '[']).unwrap_or(location.len())]
}

/// Look up a path such as `user.tags[0]`.
pub fn get_path<'a>(data: &'a Data, location: &str) -> Option<&'a Value> {
    let path = parse_path(location).ok()?;
    let mut segments = path.iter();
    let Some(Segment::Key(first)) = segments.next() else {
        return None;
    };
    let mut cur = data.get(first.as_ref())?;
    for s in segments {
        cur = match s {
            Segment::Key(k) => cur.get(k.as_ref())?,
            Segment::Index(i) => cur.get(*i)?,
        };
    }
    Some(cur)
}

/// Set a path, creating missing objects along the way.
pub fn set_path(data: &mut Data, location: &str, value: Value) -> Result<(), ExecError> {
    let path = parse_path(location)?;
    let fail = |why: &str| ExecError::new(format!("cannot assign {location:?}: {why}"));
    let mut segments = path.into_iter();
    let Some(Segment::Key(first)) = segments.next() else {
        return Err(fail("empty location"));
    };
    let mut cur = data.entry(first.into_owned()).or_insert(Value::Null);
    for s in segments {
        cur = match s {
            Segment::Key(k) => {
                if cur.is_null() {
                    *cur = Value::Object(Map::new());
                }
                let map = cur.as_object_mut().ok_or_else(|| fail("not an object"))?;
                map.entry(k.into_owned()).or_insert(Value::Null)
            }
            Segment::Index(i) => {
                let list = cur.as_array_mut().ok_or_else(|| fail("not an array"))?;
                if i == list.len() {
                    list.push(Value::Null);
                }
                list.get_mut(i).ok_or_else(|| fail("index out of bounds"))?
            }
        };
    }
    *cur = value;
    Ok(())
}

/// Remove a path. Array elements are shifted down.
pub fn delete_path(data: &mut Data, location: &str) -> Result<(), ExecError> {
    let mut path = parse_path(location)?;
    let last = path.pop();
    let mut segments = path.into_iter();
    let Some(Segment::Key(first)) = segments.next() else {
        if let Some(Segment::Key(k)) = last {
            data.remove(k.as_ref());
        }
        return Ok(());
    };
    let mut cur = data.get_mut(first.as_ref());
    for s in segments {
        cur = cur.and_then(|v| match s {
            Segment::Key(k) => v.get_mut(k.as_ref()),
            Segment::Index(i) => v.get_mut(i),
        });
    }
    match (cur, last) {
        (Some(Value::Object(m)), Some(Segment::Key(k))) => {
            m.remove(k.as_ref());
        }
        (Some(Value::Array(a)), Some(Segment::Index(i))) if i < a.len() => {
            a.remove(i);
        }
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn data(v: Value) -> Data {
        v.as_object().unwrap().clone()
    }

    /// Rule: src/data.rs, get_path, set_path, delete_path: paths with keys and indexes MUST read,
    ///   write (creating missing objects, or appending one past the end) and delete; deleting a
    ///   missing path MUST change nothing.
    /// Given: {a: {b: [1, {c: 2}]}}.
    /// When: a.b[1].c is read, set to 3; a.b[2] set to "new"; x.y.z set to true; a.b[0] and
    ///   nope.deep deleted.
    /// Then: the read gives 2, and the data is {a: {b: [{c: 3}, "new"]}, x: {y: {z: true}}}.
    /// Kind: project
    /// Catches: a path parser that misreads indexes, or writes that replace siblings.
    #[test]
    fn paths_round_trip() {
        let mut d = data(json!({"a": {"b": [1, {"c": 2}]}}));
        assert_eq!(get_path(&d, "a.b[1].c"), Some(&json!(2)));
        set_path(&mut d, "a.b[1].c", json!(3)).unwrap();
        set_path(&mut d, "a.b[2]", json!("new")).unwrap();
        set_path(&mut d, "x.y.z", json!(true)).unwrap();
        delete_path(&mut d, "a.b[0]").unwrap();
        delete_path(&mut d, "nope.deep").unwrap();
        assert_eq!(
            Value::Object(d),
            json!({"a": {"b": [{"c": 3}, "new"]}, "x": {"y": {"z": true}}})
        );
    }

    /// Rule: src/data.rs, set_path: a malformed path, or one that goes through a number, MUST be an
    ///   error.
    /// Given: {n: 1}.
    /// When: set_path is called with "", ".", "a..b", "a[", "a[x]", "a[0]b", "'q'", "n.x", "n[0]".
    /// Then: each is an error.
    /// Kind: project
    /// Catches: malformed paths accepted and written somewhere.
    #[test]
    fn bad_paths_are_errors() {
        let mut d = data(json!({"n": 1}));
        for p in ["", ".", "a..b", "a[", "a[x]", "a[0]b", "'q'", "n.x", "n[0]"] {
            assert!(set_path(&mut d, p, json!(0)).is_err(), "{p:?}");
        }
    }
}
