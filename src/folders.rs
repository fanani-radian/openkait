use serde::Serialize;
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
    for name in [
        "Sales Inquiry.pdf",
        "Service Report.pdf",
        "Order Confirmation.pdf",
    ] {
        fs::write(inbox.join(name), include_bytes!("../ui/sample.pdf"))?;
    }
    let report = organize(&inbox, &archive)?;
    let _ = session.keep();
    Ok(report)
}

pub fn organize(source: &Path, output: &Path) -> io::Result<Report> {
    let source_path = source.canonicalize()?;
    let output_path = output.canonicalize()?;
    if source_path == output_path {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Choose two different folders.",
        ));
    }
    let mut report = Report {
        paths: Paths {
            source: Some(source.to_owned()),
            output: Some(output.to_owned()),
        },
        ..Report::default()
    };

    for entry in fs::read_dir(source_path)? {
        let entry = entry?;
        let path = entry.path();
        if !entry.file_type()?.is_file()
            || !path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"))
        {
            continue;
        }
        match copy_pdf(&path, &output_path) {
            Ok(Some(name)) => {
                report.copied += 1;
                if report.examples.len() < 8 {
                    report.examples.push(name);
                }
            }
            Ok(None) => report.skipped += 1,
            Err(error) => {
                report.failed += 1;
                if report.errors.len() < 3 {
                    report
                        .errors
                        .push(format!("{}: {error}", entry.file_name().to_string_lossy()));
                }
            }
        }
    }
    Ok(report)
}

fn copy_pdf(source: &Path, output: &Path) -> io::Result<Option<String>> {
    let mut file = File::open(source)?;
    let date = OffsetDateTime::from(file.metadata()?.modified()?);
    let month = format!("{:04}-{:02}", date.year(), u8::from(date.month()));
    let directory = output.join(&month);
    match fs::create_dir(&directory) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    if directory.canonicalize()? != directory {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Archive month folder points elsewhere.",
        ));
    }

    let stem = source.file_stem().unwrap_or_default().to_string_lossy();
    let clean = stem.split_whitespace().collect::<Vec<_>>().join("-");
    let name = format!("{month}-{:02}-{}.pdf", date.day(), clean.to_lowercase());
    let destination = directory.join(&name);
    if destination.try_exists()? {
        return Ok(None);
    }

    let mut pending = tempfile::NamedTempFile::new_in(&directory)?;
    io::copy(&mut file, &mut pending)?;
    match pending.persist_noclobber(destination) {
        Ok(_) => Ok(Some(format!("{month}/{name}"))),
        Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => Ok(None),
        Err(error) => Err(error.error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
