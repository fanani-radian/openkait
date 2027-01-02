use serde::Serialize;
use sha2::{Digest, Sha256};
use std::time::{Duration, UNIX_EPOCH};
use std::{
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use time::OffsetDateTime;

#[derive(Clone, Default)]
pub struct Folders {
    paths: Arc<Mutex<Paths>>,
}

#[derive(Clone, Default, Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct Paths {
    pub source: Option<PathBuf>,
    pub output: Option<PathBuf>,
}

#[cfg(windows)]
#[derive(Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Slot {
    Source,
    Output,
}

impl Folders {
    pub fn paths(&self) -> Paths {
        self.paths.lock().expect("folder selection").clone()
    }

    #[cfg(windows)]
    pub fn select(&self, slot: Slot, path: PathBuf) {
        let mut paths = self.paths.lock().expect("folder selection");
        match slot {
            Slot::Source => paths.source = Some(path),
            Slot::Output => paths.output = Some(path),
        }
    }
}

#[derive(Default, Serialize)]
pub struct Report {
    pub paths: Paths,
    pub copied: usize,
    pub skipped: usize,
    pub failed: usize,
    examples: Vec<String>,
    errors: Vec<String>,
    #[serde(skip)]
    pub(crate) copies: Vec<CopyRecord>,
    pub(crate) output_id: Option<uuid::Uuid>,
    pub(crate) can_undo: bool,
}

const SAMPLE_NAMES: [&str; 3] = [
    "Order Confirmation.pdf",
    "Sales Inquiry.pdf",
    "Service Report.pdf",
];
const SAMPLE_DATE: Duration = Duration::from_secs(1_767_225_600);

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub(crate) struct Change {
    pub before: String,
    pub after: String,
    pub skip: bool,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
pub(crate) struct Preview {
    source: PathBuf,
    output: PathBuf,
    changes: Vec<Change>,
}

impl Preview {
    pub fn revision(&self) -> String {
        hex_digest(&Sha256::digest(
            serde_json::to_vec(self).expect("serialize preview"),
        ))
    }
}

#[derive(Serialize, serde::Deserialize)]
pub(crate) struct CopyRecord {
    pub name: String,
    fingerprint: String,
}

pub(crate) fn sample_preview() -> Preview {
    Preview {
        source: "Sample inbox".into(),
        output: "Local sample archive".into(),
        changes: SAMPLE_NAMES
            .into_iter()
            .map(|name| Change {
                before: name.to_owned(),
                after: archive_name(
                    Path::new(name),
                    OffsetDateTime::from(UNIX_EPOCH + SAMPLE_DATE),
                ),
                skip: false,
            })
            .collect(),
    }
}

pub fn sample(root: &Path) -> io::Result<Report> {
    fs::create_dir_all(root)?;
    let session = tempfile::Builder::new()
        .prefix("sample-")
        .tempdir_in(root)?;
    let inbox = session.path().join("Inbox");
    let archive = session.path().join("Archive");
    fs::create_dir(&inbox)?;
    fs::create_dir(&archive)?;
    for name in SAMPLE_NAMES {
        let mut file = File::create(inbox.join(name))?;
        io::Write::write_all(&mut file, include_bytes!("../ui/sample.pdf"))?;
        file.set_modified(UNIX_EPOCH + SAMPLE_DATE)?;
    }
    let report = organize(&inbox, &archive)?;
    let _ = session.keep();
    Ok(report)
}

pub(crate) fn preview(source: &Path, output: &Path) -> io::Result<Preview> {
    let source = source.canonicalize()?;
    let output = output.canonicalize()?;
    if source == output || !output.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Choose two different folders.",
        ));
    }
    let mut entries = fs::read_dir(&source)?.collect::<io::Result<Vec<_>>>()?;
    entries.sort_by_key(|entry| entry.file_name());
    let mut reserved = std::collections::HashSet::new();
    let mut changes = Vec::new();
    for entry in entries {
        let path = entry.path();
        if !entry.file_type()?.is_file()
            || !path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"))
        {
            continue;
        }
        let before = entry
            .file_name()
            .into_string()
            .map_err(|_| io::Error::other("This PDF name cannot be displayed."))?;
        let after = archive_name(&path, OffsetDateTime::from(entry.metadata()?.modified()?));
        let destination = checked_destination(&output, &after)?;
        let skip = fs::symlink_metadata(destination).is_ok() || !reserved.insert(after.clone());
        changes.push(Change {
            before,
            after,
            skip,
        });
    }
    Ok(Preview {
        source,
        output,
        changes,
    })
}

fn archive_name(source: &Path, date: OffsetDateTime) -> String {
    let month = format!("{:04}-{:02}", date.year(), u8::from(date.month()));
    let stem = source.file_stem().unwrap_or_default().to_string_lossy();
    let clean = stem
        .split_whitespace()
        .collect::<Vec<_>>()
        .join("-")
        .to_lowercase();
    format!("{month}/{month}-{:02}-{clean}.pdf", date.day())
}

fn checked_destination(root: &Path, relative: &str) -> io::Result<PathBuf> {
    use std::path::Component;
    let mut parts = Path::new(relative).components();
    let (Some(Component::Normal(month)), Some(Component::Normal(name)), None) =
        (parts.next(), parts.next(), parts.next())
    else {
        return Err(io::Error::other("Invalid archive path."));
    };
    let directory = root.join(month);
    match directory.canonicalize() {
        Ok(canonical) if canonical == directory && canonical.is_dir() => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        _ => return Err(io::Error::other("Archive month folder points elsewhere.")),
    }
    Ok(directory.join(name))
}

pub fn organize(source: &Path, output: &Path) -> io::Result<Report> {
    organize_preview(preview(source, output)?)
}

pub(crate) fn organize_preview(plan: Preview) -> io::Result<Report> {
    if plan.output.canonicalize()? != plan.output || plan.source.canonicalize()? != plan.source {
        return Err(io::Error::other("The selected folders changed."));
    }
    let mut report = Report {
        paths: Paths {
            source: Some(plan.source.clone()),
            output: Some(plan.output.clone()),
        },
        ..Report::default()
    };
    for change in plan.changes {
        if change.skip {
            report.skipped += 1;
            continue;
        }
        match copy_pdf(
            &plan.source.join(&change.before),
            &plan.output,
            &change.after,
        ) {
            Ok(Some(record)) => {
                report.copied += 1;
                if report.examples.len() < 8 {
                    report.examples.push(change.after);
                }
                report.copies.push(record);
            }
            Ok(None) => report.skipped += 1,
            Err(error) => {
                report.failed += 1;
                if report.errors.len() < 3 {
                    report.errors.push(format!("{}: {error}", change.before));
                }
            }
        }
    }
    Ok(report)
}

fn copy_pdf(source: &Path, output: &Path, name: &str) -> io::Result<Option<CopyRecord>> {
    if !source.symlink_metadata()?.is_file() {
        return Err(io::Error::other("Source file changed."));
    }
    let mut file = File::open(source)?;
    if archive_name(source, OffsetDateTime::from(file.metadata()?.modified()?)) != name {
        return Err(io::Error::other("Source file changed."));
    }
    let destination = checked_destination(output, name)?;
    let directory = destination.parent().expect("archive month folder");
    match fs::create_dir(directory) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    let destination = checked_destination(output, name)?;
    let mut pending = tempfile::NamedTempFile::new_in(directory)?;
    io::copy(&mut file, &mut pending)?;
    match pending.persist_noclobber(&destination) {
        Ok(file) => {
            drop(file);
            let fingerprint = fingerprint(File::open(destination)?)?;
            Ok(Some(CopyRecord {
                name: name.to_owned(),
                fingerprint,
            }))
        }
        Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => Ok(None),
        Err(error) => Err(error.error),
    }
}

fn hex_digest(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut digest = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(digest, "{byte:02x}").expect("write to string");
    }
    digest
}

fn fingerprint(mut file: File) -> io::Result<String> {
    use io::Read;
    let meta = file.metadata()?;
    let mut hash = Sha256::new();
    let mut buffer = [0; 16 * 1024];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hash.update(&buffer[..count]);
    }
    Ok(format!(
        "{}:{:?}:{:?}",
        hex_digest(&hash.finalize()),
        meta.modified()?,
        meta.created().ok()
    ))
}

pub(crate) fn undo_copy(root: &Path, record: &CopyRecord) -> io::Result<()> {
    if root.canonicalize()? != root {
        return Err(io::Error::other("Archive folder moved."));
    }
    let path = checked_destination(root, &record.name)?;
    match path.symlink_metadata() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Ok(meta) if meta.is_file() && path.canonicalize()? == path => {}
        _ => return Err(io::Error::other("Archive copy changed.")),
    }
    if fingerprint(File::open(&path)?)? != record.fingerprint {
        return Err(io::Error::other("Archive copy changed."));
    }
    fs::remove_file(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_matches_copies_and_changed_folders_require_a_new_review() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let source = root.path().join("Inbox");
        let output = root.path().join("Archive");
        fs::create_dir(&source)?;
        fs::create_dir(&output)?;
        fs::write(source.join("First.pdf"), b"original")?;
        fs::write(source.join("Notes.txt"), b"ignore")?;
        let old = preview(&source, &output)?;
        assert_eq!(old.changes.len(), 1);
        assert_eq!(fs::read_dir(&output)?.count(), 0);
        fs::write(source.join("Second.pdf"), b"another original")?;
        let reviewed = preview(&source, &output)?;
        assert!(crate::server::verify_preview(&reviewed, &old.revision()).is_err());
        let expected = reviewed
            .changes
            .iter()
            .map(|change| change.after.clone())
            .collect::<Vec<_>>();
        let report = organize_preview(reviewed)?;
        assert_eq!(report.examples, expected);
        assert_eq!(fs::read(source.join("First.pdf"))?, b"original");
        let after = preview(&source, &output)?;
        assert!(after.changes.iter().all(|change| change.skip));
        Ok(())
    }

    #[test]
    fn folder_job_preserves_input_and_does_not_overwrite_on_retry() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let first = sample(directory.path())?;
        assert_eq!(first.copied, 3);
        let source = first.paths.source.unwrap();
        let output = first.paths.output.unwrap();
        let original = source.join("Sales Inquiry.pdf");
        let archived = output.join(&first.examples[0]);
        let original_content = fs::read(&original)?;
        assert_eq!(original_content, fs::read(&archived)?);
        fs::write(&archived, b"existing archive")?;
        let second = organize(&source, &output)?;
        assert_eq!((second.copied, second.skipped), (0, 3));
        assert_eq!(fs::read(archived)?, b"existing archive");
        assert_eq!(fs::read(original)?, original_content);
        assert_eq!(
            organize(&source, &source).err().unwrap().kind(),
            io::ErrorKind::InvalidInput
        );
        Ok(())
    }
}
