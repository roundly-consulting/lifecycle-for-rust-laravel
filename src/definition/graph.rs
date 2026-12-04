//! Mermaid and Graphviz DOT renderings, byte-identical to the PHP twin's.

use super::compiled::{CompiledDefinition, StateDefinition};
use crate::enums::GraphFormat;

/// Renders `definition` in `format`.
#[must_use]
pub fn render(definition: &CompiledDefinition, format: GraphFormat) -> String {
    match format {
        GraphFormat::Mermaid => mermaid(definition),
        GraphFormat::Dot => dot(definition),
    }
}

fn mermaid(definition: &CompiledDefinition) -> String {
    let id = |key: &str| {
        definition
            .states
            .iter()
            .position(|state| state.key == key)
            .map_or_else(String::new, |index| format!("s{index}"))
    };
    let mut lines = vec!["stateDiagram-v2".to_owned()];
    for (index, state) in definition.states.iter().enumerate() {
        lines.push(format!("    state \"{}\" as s{index}", mermaid_escape(&state.label())));
    }
    lines.push(format!("    [*] --> {}", id(&definition.initial)));
    for transition in &definition.transitions {
        for from in &transition.from {
            lines.push(format!(
                "    {} --> {}: {}{}",
                id(from),
                id(&transition.to),
                mermaid_escape(&transition.name),
                if transition.system_only { " ⚙" } else { "" }
            ));
        }
    }
    for state in definition.states.iter().filter(|state| state.terminal) {
        lines.push(format!("    {} --> [*]", id(&state.key)));
    }
    for state in &definition.states {
        let note = note(state);
        if !note.is_empty() {
            lines.push(format!("    note right of {}: {note}", id(&state.key)));
        }
    }
    lines.join("\n") + "\n"
}

fn mermaid_escape(text: &str) -> String {
    text.replace('"', "#quot;")
        .replace("\r\n", " ")
        .replace(['\n', '\r'], " ")
}

fn note(state: &StateDefinition) -> String {
    let mut parts = Vec::new();
    if let Some(ttl) = &state.ttl {
        parts.push(match (&ttl.attribute, &ttl.interval) {
            (Some(attribute), _) => format!("expires at {attribute}"),
            (None, Some(interval)) => format!("ttl {interval}"),
            (None, None) => "ttl dynamic".to_owned(),
        });
        if let Some(grace) = &ttl.grace {
            parts.push(format!("grace {grace}"));
        }
    }
    if !state.quotas.is_empty() {
        parts.push("quota".to_owned());
    }
    if let Some(dwell) = &state.min_dwell {
        parts.push(format!("min dwell {dwell}"));
    }
    if let Some(sealed) = &state.sealed_after {
        parts.push(format!("sealed after {sealed}"));
    }
    parts.join(" · ")
}

fn dot(definition: &CompiledDefinition) -> String {
    let mut lines = vec![
        format!("digraph {} {{", quote(&definition.name)),
        "    rankdir=LR;".to_owned(),
        "    node [shape=box, style=rounded];".to_owned(),
        "    __start [shape=point];".to_owned(),
        format!("    __start -> {};", quote(&definition.initial)),
    ];
    for state in &definition.states {
        lines.push(format!(
            "    {} [label={}{}];",
            quote(&state.key),
            quote(&state.label()),
            if state.terminal { ", peripheries=2" } else { "" }
        ));
    }
    for transition in &definition.transitions {
        for from in &transition.from {
            lines.push(format!(
                "    {} -> {} [label={}{}];",
                quote(from),
                quote(&transition.to),
                quote(&transition.name),
                if transition.system_only { ", style=dashed" } else { "" }
            ));
        }
    }
    lines.push("}".to_owned());
    lines.join("\n") + "\n"
}

fn quote(text: &str) -> String {
    let escaped = text
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace("\r\n", " ")
        .replace(['\n', '\r'], " ");
    format!("\"{escaped}\"")
}
