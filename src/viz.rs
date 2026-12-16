//! Render charts as Mermaid or Graphviz text.

use std::fmt::Write;

use crate::builder::Kind;
use crate::chart::{Chart, Trans, ROOT};
use crate::expr::Expr;

fn label(t: &Trans) -> String {
    let guard = match (&t.label, &t.cond) {
        (Some(l), _) => Some(l.as_str()),
        (None, Some(Expr::Source(s))) => Some(s.as_str()),
        (None, Some(_)) => Some("guard"),
        (None, None) => None,
    };
    match (&t.event, guard) {
        (Some(e), Some(g)) => format!("{e} [{g}]"),
        (Some(e), None) => e.clone(),
        (None, Some(g)) => format!("[{g}]"),
        (None, None) => String::new(),
    }
}

impl Chart {
    /// A Mermaid `stateDiagram-v2`. State ids are shown as labels, so any id works.
    pub fn to_mermaid(&self) -> String {
        let mut out = String::from("stateDiagram-v2\n");
        for n in &self.nodes()[1..] {
            let suffix = match n.kind {
                Kind::ShallowHistory => " (H)",
                Kind::DeepHistory => " (H*)",
                _ => "",
            };
            let i = self.index_of(&n.id).unwrap_or(ROOT);
            let _ = writeln!(out, "    state \"{}{suffix}\" as s{i}", mermaid_text(&n.id));
        }
        self.mermaid_children(ROOT, 1, &mut out);
        for (i, n) in self.nodes().iter().enumerate() {
            for t in &n.transitions {
                // Mermaid has no arrows from the diagram itself or without a target.
                for &target in t.targets.iter().filter(|_| i != ROOT) {
                    let text = mermaid_text(&label(t));
                    let colon = if text.is_empty() { "" } else { " : " };
                    let _ = writeln!(out, "    s{i} --> s{target}{colon}{text}");
                }
            }
        }
        out
    }

    fn mermaid_children(&self, i: usize, depth: usize, out: &mut String) {
        let n = self.node(i);
        let pad = "    ".repeat(depth);
        for &t in &n.initial.targets {
            // An arrow may only point at a direct child; deeper targets are implied.
            let child = n
                .children
                .iter()
                .chain(&n.histories)
                .copied()
                .find(|&c| c == t || self.is_descendant(t, c));
            if let Some(c) = child {
                let _ = writeln!(out, "{pad}[*] --> s{c}");
            }
        }
        for (k, &c) in n.children.iter().enumerate() {
            if n.kind == Kind::Parallel && k > 0 {
                let _ = writeln!(out, "{pad}--");
            }
            let child = self.node(c);
            if child.children.is_empty() {
                let _ = writeln!(out, "{pad}s{c}");
            } else {
                let _ = writeln!(out, "{pad}state s{c} {{");
                self.mermaid_children(c, depth + 1, out);
                let _ = writeln!(out, "{pad}}}");
            }
            if child.kind == Kind::Final {
                let _ = writeln!(out, "{pad}s{c} --> [*]");
            }
        }
        for &h in &n.histories {
            let _ = writeln!(out, "{pad}s{h}");
        }
    }

    /// A Graphviz digraph with nested clusters.
    pub fn to_dot(&self) -> String {
        let mut out = String::from(
            "digraph statechart {\n    compound=true;\n    node [shape=box, style=rounded];\n",
        );
        self.dot_children(ROOT, 1, &mut out);
        for (i, n) in self.nodes().iter().enumerate().skip(1) {
            for t in &n.transitions {
                for &target in &t.targets {
                    let mut attrs = format!("label=\"{}\"", dot_text(&label(t)));
                    for (end, s) in [("ltail", i), ("lhead", target)] {
                        if !self.node(s).children.is_empty() {
                            let _ = write!(attrs, ", {end}=cluster_{s}");
                        }
                    }
                    let (from, to) = (self.dot_anchor(i), self.dot_anchor(target));
                    let _ = writeln!(out, "    s{from} -> s{to} [{attrs}];");
                }
            }
        }
        out.push_str("}\n");
        out
    }

    /// Graphviz edges connect nodes, not clusters: use the first leaf inside.
    fn dot_anchor(&self, mut i: usize) -> usize {
        while let Some(&c) = self.node(i).children.first() {
            i = c;
        }
        i
    }

    fn dot_children(&self, i: usize, depth: usize, out: &mut String) {
        let pad = "    ".repeat(depth);
        let n = self.node(i);
        for &c in n.children.iter().chain(&n.histories) {
            let child = self.node(c);
            let id = dot_text(&child.id);
            if child.children.is_empty() {
                let attrs = match child.kind {
                    Kind::Final => format!("label=\"{id}\", peripheries=2"),
                    Kind::ShallowHistory => format!("label=\"H\", tooltip=\"{id}\", shape=circle"),
                    Kind::DeepHistory => format!("label=\"H*\", tooltip=\"{id}\", shape=circle"),
                    _ => format!("label=\"{id}\""),
                };
                let _ = writeln!(out, "{pad}s{c} [{attrs}];");
            } else {
                let style = if child.kind == Kind::Parallel { "dashed" } else { "rounded" };
                let _ = writeln!(out, "{pad}subgraph cluster_{c} {{");
                let _ = writeln!(out, "{pad}    label=\"{id}\"; style={style};");
                self.dot_children(c, depth + 1, out);
                let _ = writeln!(out, "{pad}}}");
            }
        }
    }
}

fn dot_text(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', " ")
}

/// Mermaid has no escape character, only `#code;` entities.
fn mermaid_text(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '"' | '#' | ';' | ':' | '<' | '>' | '{' | '}' => format!("#{};", c as u32),
            '\n' => " ".into(),
            c => c.into(),
        })
        .collect()
}
