use boatmem_protocol::{Result, SearchRead, SourceInput, require};
use boatmem_store::{Known, Store, now};
use serde::Serialize;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Default, Serialize)]
pub struct Report {
    imported: usize,
    unchanged: usize,
    skipped_non_utf8: Vec<Issue>,
    pub errors: Vec<Issue>,
    final_tx_seq: u64,
}

#[derive(Serialize)]
pub struct Issue {
    path: String,
    reason: String,
}

pub fn run(
    store: &Store,
    root: &Path,
    namespace: &str,
    extensions: &[String],
    include_hidden: bool,
) -> Result<Report> {
    require(!namespace.trim().is_empty(), "namespace is required")?;
    require(root.is_dir(), "import path must be a directory")?;
    let extensions: BTreeSet<_> = extensions
        .iter()
        .map(|extension| {
            extension
                .trim()
                .trim_start_matches('.')
                .to_ascii_lowercase()
        })
        .collect();
    require(
        !extensions.is_empty() && !extensions.contains(""),
        "supply nonempty extensions",
    )?;

    let mut report = Report::default();
    let mut files = Vec::new();
    let mut directories = vec![(String::new(), root.to_path_buf())];
    while let Some((relative, directory)) = directories.pop() {
        let label = if relative.is_empty() { "." } else { &relative };
        match fs::read_dir(directory) {
            Ok(entries) => {
                for entry in entries {
                    let entry = match entry {
                        Ok(entry) => entry,
                        Err(err) => {
                            report.errors.push(issue(label, err));
                            continue;
                        }
                    };
                    let name = entry.file_name();
                    let name_str = name.to_string_lossy();
                    if !include_hidden && name_str.starts_with('.') {
                        continue;
                    }
                    let path = relative_path(&relative, &name_str);
                    if name.to_str().is_none() {
                        report.errors.push(issue(&path, "path is not UTF-8"));
                        continue;
                    }
                    match entry.file_type() {
                        Ok(kind) if kind.is_dir() => directories.push((path, entry.path())),
                        Ok(kind) if kind.is_file() => {
                            let file = entry.path();
                            let extension = file.extension().and_then(|ext| ext.to_str());
                            if let Some(ext) = extension.map(str::to_ascii_lowercase)
                                && extensions.contains(&ext)
                            {
                                files.push((path, file, ext));
                            }
                        }
                        Ok(_) => {}
                        Err(err) => report.errors.push(issue(&path, err)),
                    }
                }
            }
            Err(err) => report.errors.push(issue(label, err)),
        }
    }
    files.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    for (relative, path, extension) in files {
        import_file(store, namespace, relative, path, &extension, &mut report);
    }
    report
        .errors
        .sort_unstable_by(|a, b| (&a.path, &a.reason).cmp(&(&b.path, &b.reason)));
    report.final_tx_seq = store.with_search_snapshot(now(), Known::Latest, |reader| {
        Ok(reader.watermark().known_seq)
    })?;
    Ok(report)
}

fn import_file(
    store: &Store,
    namespace: &str,
    relative: String,
    path: PathBuf,
    extension: &str,
    report: &mut Report,
) {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) => {
            report.errors.push(issue(&relative, err));
            return;
        }
    };
    if std::str::from_utf8(&bytes).is_err() || bytes.contains(&0) {
        report
            .skipped_non_utf8
            .push(issue(&relative, "invalid UTF-8 or binary NUL byte"));
        return;
    }
    let input = SourceInput {
        namespace: namespace.into(),
        upstream_object_id: relative.clone(),
        upstream_version: None,
        media_type: if extension == "md" {
            "text/markdown"
        } else {
            "text/plain"
        }
        .into(),
        parent_revision_id: None,
        bytes,
    };
    match store.ingest_changed(now(), input) {
        Ok(Some(_)) => report.imported += 1,
        Ok(None) => report.unchanged += 1,
        Err(err) => report.errors.push(issue(&relative, err)),
    }
}

fn relative_path(parent: &str, name: &str) -> String {
    if parent.is_empty() {
        name.into()
    } else {
        format!("{parent}/{name}")
    }
}

fn issue(path: &str, reason: impl std::fmt::Display) -> Issue {
    Issue {
        path: path.into(),
        reason: reason.to_string(),
    }
}
