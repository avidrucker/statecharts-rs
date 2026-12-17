//! Load charts from SCXML documents.
//!
//! Expressions are kept as text and evaluated by the machine's
//! [`ExecutionModel`](crate::ExecutionModel), by default [`EcmaModel`](crate::EcmaModel).
//! Documents with a DTD are refused, so entity expansion attacks do not apply.

use std::fmt;
use std::path::{Path, PathBuf};

use roxmltree::{Document, Node};
use serde_json::Value;

use crate::builder::{eventless, on, Binding, Invoke, InvokeSource, Kind, State, Transition};
use crate::chart::{Chart, ChartError};
use crate::expr::{source, Action, Expr, Payload, SendSpec};

/// Nesting limit for elements, so hostile input cannot overflow the stack.
const MAX_DEPTH: usize = 100;

/// Why a document could not be loaded.
#[derive(Debug)]
#[non_exhaustive]
pub enum LoadError {
    /// Not well-formed XML, or it has a DTD.
    Xml(roxmltree::Error),
    /// Valid XML that breaks an SCXML rule.
    Invalid(String),
    /// An SCXML feature this crate does not implement.
    Unsupported(String),
    /// A referenced file could not be read.
    Io(PathBuf, std::io::Error),
    /// The chart structure is invalid.
    Chart(ChartError),
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LoadError::Xml(e) => write!(f, "invalid XML: {e}"),
            LoadError::Invalid(m) => write!(f, "invalid SCXML: {m}"),
            LoadError::Unsupported(m) => write!(f, "unsupported SCXML: {m}"),
            LoadError::Io(p, e) => write!(f, "cannot read {}: {e}", p.display()),
            LoadError::Chart(e) => write!(f, "invalid chart: {e}"),
        }
    }
}

impl std::error::Error for LoadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            LoadError::Xml(e) => Some(e),
            LoadError::Io(_, e) => Some(e),
            LoadError::Chart(e) => Some(e),
            _ => None,
        }
    }
}

impl From<ChartError> for LoadError {
    fn from(e: ChartError) -> Self {
        LoadError::Chart(e)
    }
}

type Result<T> = std::result::Result<T, LoadError>;

/// Parse a document. It may not refer to files through `<data src>`.
#[allow(clippy::should_implement_trait)]
pub fn from_str(xml: &str) -> Result<Chart> {
    parse(xml, None)
}

/// Load a document. `<data src>` may refer to files in the same directory or
/// below it.
pub fn from_file(path: impl AsRef<Path>) -> Result<Chart> {
    let path = path.as_ref();
    let xml = std::fs::read_to_string(path).map_err(|e| LoadError::Io(path.into(), e))?;
    let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    parse(&xml, Some(dir))
}

/// What [`file_loader`] returns.
pub type ChartLoader = Box<dyn Fn(&str) -> std::result::Result<Chart, String> + Send + Sync>;

/// A chart loader for [`Machine::with_chart_loader`](crate::Machine::with_chart_loader)
/// that resolves `<invoke src="file:...">` inside `dir`.
pub fn file_loader(dir: impl Into<PathBuf>) -> ChartLoader {
    let dir = dir.into();
    Box::new(move |src| resolve(&dir, src).and_then(from_file).map_err(|e| e.to_string()))
}

/// Find `src` inside `dir`, refusing anything that escapes it.
fn resolve(dir: &Path, src: &str) -> Result<PathBuf> {
    let relative = src.strip_prefix("file:").unwrap_or(src);
    let joined = dir.join(relative);
    let canonical = |p: &Path| p.canonicalize().map_err(|e| LoadError::Io(p.into(), e));
    let path = canonical(&joined)?;
    if !path.starts_with(canonical(dir)?) {
        return Err(LoadError::Invalid(format!("{src:?} is outside the document's directory")));
    }
    Ok(path)
}

fn parse(xml: &str, dir: Option<&Path>) -> Result<Chart> {
    let doc = Document::parse(xml).map_err(LoadError::Xml)?;
    Loader { dir, depth: 0 }.root(doc.root_element())
}

struct Loader<'d> {
    dir: Option<&'d Path>,
    depth: usize,
}

type El<'a> = Node<'a, 'a>;

fn elements<'a>(el: El<'a>) -> impl Iterator<Item = El<'a>> {
    el.children().filter(Node::is_element)
}

fn tag<'a>(el: El<'a>) -> &'a str {
    el.tag_name().name()
}

fn attr_expr(el: El<'_>, name: &str) -> Option<Expr> {
    el.attribute(name).map(source)
}

/// `name` as a literal, or `nameexpr` as an expression.
fn literal_or_expr(el: El<'_>, name: &str) -> Option<Expr> {
    el.attribute(name).map(Expr::from).or_else(|| attr_expr(el, &format!("{name}expr")))
}

fn required<'a>(el: El<'a>, name: &str) -> Result<&'a str> {
    el.attribute(name).ok_or_else(|| LoadError::Invalid(format!("<{}> needs {name:?}", tag(el))))
}

fn words(text: Option<&str>) -> Vec<String> {
    text.unwrap_or_default().split_whitespace().map(Into::into).collect()
}

fn text(el: El<'_>) -> String {
    el.children().filter(Node::is_text).filter_map(|n| n.text()).collect()
}

/// Inline content: XML stays text, JSON is parsed, anything else is a string with
/// normalized whitespace.
fn inline_value(el: El<'_>) -> Option<Value> {
    if let Some(child) = elements(el).next() {
        return Some(el.document().input_text()[child.range()].into());
    }
    text_value(&text(el))
}

fn text_value(text: &str) -> Option<Value> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    Some(
        serde_json::from_str(text)
            .unwrap_or_else(|_| text.split_whitespace().collect::<Vec<_>>().join(" ").into()),
    )
}

fn unsupported<T>(what: impl Into<String>) -> Result<T> {
    Err(LoadError::Unsupported(what.into()))
}

impl Loader<'_> {
    fn nested<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(LoadError::Invalid("elements are nested too deeply".into()));
        }
        let out = f(self);
        self.depth -= 1;
        out
    }

    fn root(&mut self, el: El<'_>) -> Result<Chart> {
        if tag(el) != "scxml" {
            return Err(LoadError::Invalid("the root element is not <scxml>".into()));
        }
        let binding = match el.attribute("binding") {
            Some("late") => Binding::Late,
            Some("early") | None => Binding::Early,
            Some(b) => return Err(LoadError::Invalid(format!("unknown binding {b:?}"))),
        };
        let mut s = State::new(Kind::Root, "")
            .name(el.attribute("name").unwrap_or_default())
            .binding(binding);
        s.initial = words(el.attribute("initial"));
        self.children(el, &mut s)?;
        Ok(s.build()?)
    }

    fn state(&mut self, el: El<'_>) -> Result<State> {
        self.nested(|l| {
            let kind = match (tag(el), el.attribute("type")) {
                ("state", _) => Kind::State,
                ("parallel", _) => Kind::Parallel,
                ("final", _) => Kind::Final,
                (_, Some("deep")) => Kind::DeepHistory,
                (_, Some("shallow") | None) => Kind::ShallowHistory,
                (_, Some(t)) => {
                    return Err(LoadError::Invalid(format!("unknown history type {t:?}")))
                }
            };
            let mut s = State::new(kind, el.attribute("id").unwrap_or_default());
            s.initial = words(el.attribute("initial"));
            l.children(el, &mut s)?;
            Ok(s)
        })
    }

    fn children(&mut self, el: El<'_>, s: &mut State) -> Result<()> {
        for c in elements(el) {
            match tag(c) {
                "state" | "parallel" | "final" | "history" => s.children.push(self.state(c)?),
                "transition" => {
                    let t = self.transition(c)?;
                    s.push_transition(t);
                }
                "onentry" => s.on_entry.push(self.content(c)?),
                "onexit" => s.on_exit.push(self.content(c)?),
                "datamodel" => {
                    for d in elements(c).filter(|d| tag(*d) == "data") {
                        s.data.push((required(d, "id")?.into(), self.data(d)?));
                    }
                }
                "initial" => {
                    let t = elements(c).find(|t| tag(*t) == "transition").ok_or_else(|| {
                        LoadError::Invalid("<initial> needs a <transition>".into())
                    })?;
                    let t = self.transition(t)?;
                    s.initial = t.targets;
                    s.initial_content = t.content;
                }
                "invoke" => s.invokes.push(self.invoke(c)?),
                "donedata" => s.done_data = Some(self.payload(c)?),
                // A document-level script runs once, before any state is entered.
                "script" if s.kind == Kind::Root => s.on_entry.push(vec![script(c)?]),
                other => return unsupported(format!("<{other}> inside <{}>", tag(el))),
            }
        }
        Ok(())
    }

    fn data(&self, el: El<'_>) -> Result<Expr> {
        if let Some(e) = attr_expr(el, "expr") {
            return Ok(e);
        }
        if let Some(src) = el.attribute("src") {
            let Some(dir) = self.dir else {
                return unsupported("<data src> in a document that was not loaded from a file");
            };
            let path = resolve(dir, src)?;
            let text = std::fs::read_to_string(&path).map_err(|e| LoadError::Io(path, e))?;
            return Ok(Expr::Value(text_value(&text).unwrap_or_default()));
        }
        Ok(Expr::Value(inline_value(el).unwrap_or_default()))
    }

    fn transition(&mut self, el: El<'_>) -> Result<Transition> {
        let mut t = el.attribute("event").map_or_else(eventless, on);
        t.cond = attr_expr(el, "cond");
        t.targets = words(el.attribute("target"));
        t.internal = match el.attribute("type") {
            Some("internal") => true,
            Some("external") | None => false,
            Some(k) => return Err(LoadError::Invalid(format!("unknown transition type {k:?}"))),
        };
        t.content = self.content(el)?;
        Ok(t)
    }

    fn payload(&self, el: El<'_>) -> Result<Payload> {
        let mut p = Payload { namelist: words(el.attribute("namelist")), ..Default::default() };
        for c in elements(el) {
            match tag(c) {
                "param" => {
                    let value = attr_expr(c, "expr").or_else(|| attr_expr(c, "location"));
                    let value = value.ok_or_else(|| {
                        LoadError::Invalid("<param> needs \"expr\" or \"location\"".into())
                    })?;
                    p.params.push((required(c, "name")?.into(), value));
                }
                "content" => {
                    let value = attr_expr(c, "expr");
                    p.content =
                        Some(value.unwrap_or_else(|| inline_value(c).unwrap_or_default().into()));
                }
                // Handled by `invoke`.
                "finalize" => {}
                other => return unsupported(format!("<{other}> inside <{}>", tag(el))),
            }
        }
        Ok(p)
    }

    fn invoke(&mut self, el: El<'_>) -> Result<Invoke> {
        let mut payload = self.payload(el)?;
        payload.content = None;
        let content = elements(el).find(|c| tag(*c) == "content");
        let source = match (literal_or_expr(el, "src"), content) {
            (Some(src), _) => InvokeSource::Src(src),
            (None, Some(c)) => match (attr_expr(c, "expr"), elements(c).next()) {
                (Some(e), _) => InvokeSource::Document(e),
                (None, Some(chart)) if tag(chart) == "scxml" => {
                    InvokeSource::Chart(self.nested(|l| l.root(chart))?.into())
                }
                _ => InvokeSource::Document(inline_value(c).unwrap_or_default().into()),
            },
            (None, None) => InvokeSource::Src(Value::Null.into()),
        };
        let mut i = Invoke::new(source);
        i.kind = literal_or_expr(el, "type");
        i.id = el.attribute("id").map(Into::into);
        i.id_location = el.attribute("idlocation").map(Into::into);
        i.autoforward = el.attribute("autoforward") == Some("true");
        i.payload = payload;
        if let Some(f) = elements(el).find(|c| tag(*c) == "finalize") {
            i.finalize = self.content(f)?;
        }
        Ok(i)
    }

    // ---- Executable content ----------------------------------------------

    fn content(&mut self, el: El<'_>) -> Result<Vec<Action>> {
        elements(el).map(|c| self.action(c)).collect()
    }

    fn action(&mut self, el: El<'_>) -> Result<Action> {
        Ok(match tag(el) {
            "script" => script(el)?,
            "assign" => Action::Assign {
                location: required(el, "location")?.into(),
                value: attr_expr(el, "expr")
                    .unwrap_or_else(|| inline_value(el).unwrap_or_default().into()),
            },
            "raise" => Action::Raise { event: required(el, "event")?.into(), data: None },
            "log" => Action::Log {
                label: el.attribute("label").map(Into::into),
                value: attr_expr(el, "expr").unwrap_or(Expr::Value(Value::Null)),
            },
            "send" => Action::Send(Box::new(SendSpec {
                event: literal_or_expr(el, "event"),
                target: literal_or_expr(el, "target"),
                delay: literal_or_expr(el, "delay"),
                id: el.attribute("id").map(Into::into),
                id_location: el.attribute("idlocation").map(Into::into),
                kind: literal_or_expr(el, "type"),
                payload: self.payload(el)?,
            })),
            "cancel" => Action::Cancel(literal_or_expr(el, "sendid").ok_or_else(|| {
                LoadError::Invalid("<cancel> needs \"sendid\" or \"sendidexpr\"".into())
            })?),
            "if" => self.nested(|l| l.if_action(el))?,
            "foreach" => Action::Foreach {
                array: source(required(el, "array")?),
                item: required(el, "item")?.into(),
                index: el.attribute("index").map(Into::into),
                content: self.nested(|l| l.content(el))?,
            },
            other => return unsupported(format!("<{other}> as executable content")),
        })
    }

    fn if_action(&mut self, el: El<'_>) -> Result<Action> {
        let mut branches = vec![(Some(source(required(el, "cond")?)), Vec::new())];
        for c in elements(el) {
            match tag(c) {
                "elseif" => branches.push((Some(source(required(c, "cond")?)), Vec::new())),
                "else" => branches.push((None, Vec::new())),
                _ => {
                    let action = self.action(c)?;
                    if let Some((_, content)) = branches.last_mut() {
                        content.push(action);
                    }
                }
            }
        }
        Ok(Action::If(branches))
    }
}

fn script(el: El<'_>) -> Result<Action> {
    if el.has_attribute("src") {
        return unsupported("<script src>");
    }
    Ok(Action::ScriptSource(text(el)))
}
