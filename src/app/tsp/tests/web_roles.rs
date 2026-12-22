use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

// These exact roles use their kind, node properties, or parent layout instead of a role rule.
const KIND_LAYOUT: &[&str] = &[
    "omp.app.screen",         // Full overlay size and modal props.
    "omp.session",            // Surface metadata, not a node.
    "omp.select",             // The list kind handles selection, sizing and item layout inside autocomplete.
    "omp.composer.agent",     // A plain label in the focus chip and a name source for the tray.
    "omp.fleet.receipt.name", // Text in the receipt header.
    "omp.fleet.receipt.verb",
    "omp.hud.job.name", // Row, grow, wrap and truncate props size these two jobs fields.
    "omp.hud.job.tail",
    "omp.recap",         // Icon and text already have aligned, spaced children.
    "omp.notice.info",   // Icon and growing text column carry their alignment props.
    "omp.review.diff",   // The list, split and item props lay out file, source and line number columns.
    "omp.shell.history", // Ordinary column keeps its child tool outside the work fold.
    "omp.tool.file",     // The row uses props for gap and path/status truncation.
    "omp.tool.read",     // The tool kind handles the inline header and its body.
    "omp.tray.call",     // The doing row and single-line text props clip the call.
    "omp.tray.ev.text",  // The event row supplies alignment, gap and tone.
    "omp.tray.ev.tool",
    "omp.tray.role",           // Plain label in the tray head.
    "omp.tray.runs",           // The meta row and shrink and wrap props clip the model label.
    "omp.usage.section.title", // Plain text in the wrap-capable usage header.
];

// The separate dock layout task covers these roles. Do not accept other names by prefix.
const DOCK_LAYOUT: &[&str] =
    &["omp.hud.activity", "omp.hud.progress", "omp.hud.status", "omp.hud.todo", "omp.queue.count", "omp.working.label", "omp.working.sep"];

fn role_suffix(text: &str) -> Option<&str> {
    text.strip_prefix(env!("COLLAB_TERN_ROLE_PREFIX"))
        .or_else(|| text.strip_prefix(env!("COLLAB_WEB_ROLE_PREFIX")))
        .filter(|tail| tail.split('.').all(|part| !part.is_empty() && part.bytes().all(|ch| ch.is_ascii_alphanumeric() || b"_-".contains(&ch))))
}

fn each_file(dir: &Path, ext: &str, visit: &mut impl FnMut(&Path, &str)) {
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        let ty = entry.file_type().unwrap();
        if ty.is_dir() && entry.file_name() != "tests" {
            each_file(&path, ext, visit);
        } else if ty.is_file() && path.extension().is_some_and(|got| got == ext) && entry.file_name() != "tests.rs" {
            visit(&path, &fs::read_to_string(&path).unwrap());
        }
    }
}

fn record_roles(record: &Value, visit: &mut impl FnMut(&str)) {
    if let Some(values) = record.as_array() {
        for value in values {
            record_roles(value, visit);
        }
    } else if let Some(props) = record.as_object() {
        if let Some(role) = props.get("role").and_then(Value::as_str).and_then(role_suffix) {
            visit(role);
        }
        for value in props.values() {
            record_roles(value, visit);
        }
    }
}

fn css_roles(sheet: &str) -> impl Iterator<Item = &str> {
    sheet.split("[data-role").skip(1).filter_map(|suffix| {
        let (selector, _) = suffix.split_once(']')?;
        let (_, value) = selector.split_once('=')?;
        let role = value.trim().trim_matches(['\'', '"']);
        role_suffix(role)
    })
}

#[test]
fn collab_protocol_roles_have_web_layout_or_an_explicit_exception() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut sent = BTreeMap::new();
    let registry = root.join("web/registry.json");
    for role in fs::read_to_string(&registry).unwrap().split('"').filter_map(role_suffix) {
        sent.insert(role.to_owned(), registry.clone());
    }
    each_file(&root.join("src/tui"), "rs", &mut |path, source| {
        for role in source.split('"').filter_map(role_suffix) {
            sent.entry(role.to_owned()).or_insert_with(|| path.to_owned());
        }
    });
    each_file(&root.join("web/fixtures"), "jsonl", &mut |path, recording| {
        for line in recording.lines().filter(|line| !line.trim().is_empty()) {
            let record: Value = serde_json::from_str(line).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
            record_roles(&record, &mut |role| {
                sent.entry(role.to_owned()).or_insert_with(|| path.to_owned());
            });
        }
    });
    let mut covered: BTreeSet<String> = KIND_LAYOUT.iter().chain(DOCK_LAYOUT).filter_map(|role| role_suffix(role)).map(str::to_owned).collect();
    let tsp = root.join("web/src/tsp");
    each_file(&tsp, "css", &mut |_, sheet| covered.extend(css_roles(sheet).map(str::to_owned)));
    for name in ["parts.ts", "kinds/controls.tsx", "kinds/tape.tsx", "kinds/tray.tsx"] {
        let source = fs::read_to_string(tsp.join(name)).unwrap();
        let mut strings = source.split('"');
        while let Some(role) = strings.nth(1) {
            if strings.clone().next().is_some_and(|after| after.starts_with(':'))
                && let Some(role) = role_suffix(role)
            {
                covered.insert(role.to_owned());
            }
        }
    }
    let missing: Vec<_> = sent.iter().filter(|(role, _)| !covered.contains(role.as_str())).map(|(role, path)| format!("{role} ({})", path.display())).collect();
    assert!(missing.is_empty(), "No web layout or exception for:\n{}", missing.join("\n"));
}
