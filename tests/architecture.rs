use std::{
    fs,
    path::{Path, PathBuf},
};

fn rust_files(path: &Path, files: &mut Vec<PathBuf>) {
    if path.is_dir() {
        let mut entries: Vec<_> = fs::read_dir(path)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        entries.sort();
        for entry in entries {
            rust_files(&entry, files);
        }
    } else if path.extension().is_some_and(|extension| extension == "rs") {
        files.push(path.to_owned());
    }
}

// A heuristic: strings and `//` comments are stripped naively, not parsed.
fn is_identifier_char(character: char) -> bool {
    character.is_alphanumeric() || character == '_'
}

/// Whether `code` mentions `needle` starting and ending on identifier boundaries.
fn mentions(code: &str, needle: &str) -> bool {
    code.match_indices(needle).any(|(start, _)| {
        let before = code[..start].chars().next_back();
        let after = code[start + needle.len()..].chars().next();
        !before.is_some_and(is_identifier_char)
            && (needle.ends_with("::") || !after.is_some_and(is_identifier_char))
    })
}

/// The ways code can name module `module`: `module::item` or `crate::module`.
fn module_paths(modules: &[&str]) -> Vec<String> {
    modules
        .iter()
        .flat_map(|module| [format!("{module}::"), format!("crate::{module}")])
        .collect()
}

fn violations(file: &Path, forbidden: &[String]) -> Vec<String> {
    let source = fs::read_to_string(file).unwrap();
    let mut found = Vec::new();
    for (index, line) in source.lines().enumerate() {
        let code = line.split("//").next().unwrap_or_default();
        let code = code.split('"').step_by(2).collect::<String>();
        for needle in forbidden {
            if mentions(&code, needle) {
                found.push(format!("{}:{}: {needle}", file.display(), index + 1));
            }
        }
    }
    found
}

fn scan(root: &str, forbidden: &[String]) -> Vec<String> {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    rust_files(&src.join(root), &mut files);
    if files.is_empty() {
        panic!("no source files found for {root}");
    }
    files
        .iter()
        .flat_map(|file| violations(file, forbidden))
        .collect()
}

#[test]
fn layers_only_depend_inwards() {
    let crates = |names: &[&str]| {
        names
            .iter()
            .map(|name| name.to_string())
            .collect::<Vec<_>>()
    };
    let domain_forbidden = [
        crates(&["clap", "rusqlite"]),
        module_paths(&["cli", "infrastructure", "application"]),
    ]
    .concat();
    let application_forbidden = [crates(&["clap"]), module_paths(&["cli"])].concat();
    let infrastructure_forbidden = module_paths(&["cli", "application"]);

    let mut found = Vec::new();
    found.extend(scan("domain.rs", &domain_forbidden));
    found.extend(scan("application.rs", &application_forbidden));
    found.extend(scan("application", &application_forbidden));
    found.extend(scan("infrastructure", &infrastructure_forbidden));
    assert!(found.is_empty(), "layer violations:\n{}", found.join("\n"));
}
