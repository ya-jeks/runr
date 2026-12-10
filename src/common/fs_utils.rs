//! File system helpers for files that must never be left empty or half written.

use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

use anyhow::Result;

/// Replaces the content of `path` atomically: the new content is written to a
/// temporary file next to `path`, flushed to disk and renamed over `path`.
///
/// A reader (and a crash at any point) sees either the old or the new content,
/// never a truncated file, and a failed write leaves `path` untouched. The file
/// mode of `path` is kept; a file that does not exist yet is created with
/// mode `0644`.
pub fn replace_file(path: &Path, content: &[u8]) -> Result<()> {
    let mut tmp_name = path.file_name().unwrap_or_default().to_os_string();
    tmp_name.push(".tmp");
    let tmp_path = path.with_file_name(tmp_name);

    let outcome = write_and_rename(path, &tmp_path, content);
    if outcome.is_err() {
        let _ = std::fs::remove_file(&tmp_path);
    }
    outcome
}

fn write_and_rename(path: &Path, tmp_path: &Path, content: &[u8]) -> Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    // Says what has to be changed for the two common causes, next to the raw error.
    let explain = |e: std::io::Error| {
        let hint = match e.kind() {
            std::io::ErrorKind::ReadOnlyFilesystem => ": the file system is read-only".to_string(),
            std::io::ErrorKind::PermissionDenied => {
                format!(": permission denied, {} must be writable", dir.display())
            }
            std::io::ErrorKind::NotFound => ": it or its directory does not exist".to_string(),
            _ => String::new(),
        };
        anyhow::Error::new(e).context(format!("cannot update {}{hint}", path.display()))
    };

    (|| -> std::io::Result<()> {
        // 0600 until the file is complete: the content can be secret and must not
        // be readable through the temporary name by more people than through `path`.
        let mut tmp_file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(tmp_path)?;
        tmp_file.write_all(content)?;
        let mode = match std::fs::metadata(path) {
            Ok(existing) => existing.permissions(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                std::fs::Permissions::from_mode(0o644)
            }
            Err(e) => return Err(e),
        };
        tmp_file.set_permissions(mode)?;
        tmp_file.sync_all()?;
        std::fs::rename(tmp_path, path)?;
        Ok(())
    })()
    .map_err(explain)?;

    // Make the rename durable as well: after a crash the old content must not
    // reappear under the old name.
    if let Ok(dir) = std::fs::File::open(dir) {
        let _ = dir.sync_all();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap()
    }

    #[test]
    fn should_replace_the_content_and_leave_no_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("unit.service");
        std::fs::write(&path, "old\n").unwrap();

        replace_file(&path, b"new\n").unwrap();

        assert_eq!(read(&path), "new\n");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn should_keep_the_file_mode() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("unit.service");
        std::fs::write(&path, "old\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();

        replace_file(&path, b"new\n").unwrap();

        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o640
        );
    }

    #[test]
    fn should_keep_the_old_content_when_the_write_fails() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("unit.service");
        std::fs::write(&path, "old\n").unwrap();
        // A directory where the temporary file has to be created: nothing can be written.
        std::fs::create_dir(dir.path().join("unit.service.tmp")).unwrap();

        let err = replace_file(&path, b"new\n").unwrap_err().to_string();

        assert!(err.contains("cannot update"), "{err}");
        assert!(err.contains("unit.service"), "{err}");
        assert_eq!(read(&path), "old\n");
    }

    #[test]
    fn should_create_a_missing_file() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.jsonl");

        replace_file(&path, b"first\n").unwrap();
        replace_file(&path, b"first\nsecond\n").unwrap();

        assert_eq!(read(&path), "first\nsecond\n");
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o644
        );
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn should_name_a_missing_directory() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nowhere").join("state.json");

        let err = replace_file(&path, b"new\n").unwrap_err().to_string();

        assert!(err.contains("cannot update"), "{err}");
        assert!(err.contains("state.json"), "{err}");
    }
}
