use std::collections::hash_map::RandomState;
use std::fmt::Write as _;
use std::fs::{self, DirBuilder};
use std::hash::{BuildHasher, Hasher};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::engine::db::{
    ApplyError, CloseError, Db, OpenError, SnapshotError, StepControl, apply_create_index,
};

pub const WORK_DIR_PREFIX: &str = "qenome-";
const WORK_DIR_RANDOM_BYTES: usize = 12;
const WORK_DIR_ATTEMPTS: usize = 4;

#[derive(Debug)]
pub enum PrepareError {
    OpenSource(OpenError),
    Snapshot(SnapshotError),
    CloseSource(CloseError),
    CopyVariant(io::Error),
}

pub fn temp_parent_path(temp_parent: Option<&str>) -> &str {
    match temp_parent {
        Some(value) if !value.is_empty() => value,
        _ => "/tmp",
    }
}

pub fn windows_temp_parent<'a>(
    tmp: Option<&'a str>,
    temp: Option<&'a str>,
    userprofile: Option<&'a str>,
) -> Option<&'a str> {
    [tmp, temp, userprofile]
        .into_iter()
        .flatten()
        .find(|value| !value.is_empty())
}

pub fn default_temp_parent() -> PathBuf {
    #[cfg(windows)]
    {
        let tmp = std::env::var("TMP").ok();
        let temp = std::env::var("TEMP").ok();
        let profile = std::env::var("USERPROFILE").ok();
        let chosen = windows_temp_parent(tmp.as_deref(), temp.as_deref(), profile.as_deref());
        PathBuf::from(temp_parent_path(chosen))
    }
    #[cfg(not(windows))]
    {
        let tmpdir = std::env::var("TMPDIR").ok();
        PathBuf::from(temp_parent_path(tmpdir.as_deref()))
    }
}

pub struct WorkDir {
    name: String,
    path: PathBuf,
    baseline_path: PathBuf,
    variant_path: PathBuf,
    removed: bool,
}

impl WorkDir {
    pub fn create(parent_path: &Path) -> io::Result<Self> {
        let mut builder = DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }

        for _ in 0..WORK_DIR_ATTEMPTS {
            let name = random_work_dir_name();
            let candidate = parent_path.join(&name);
            match builder.create(&candidate) {
                Ok(()) => {
                    let canonical = match fs::canonicalize(&candidate) {
                        Ok(resolved) => resolved,
                        Err(err) => {
                            let _ = fs::remove_dir_all(&candidate);
                            return Err(err);
                        }
                    };
                    let baseline_path = canonical.join("baseline.db");
                    let variant_path = canonical.join("variant.db");
                    return Ok(Self {
                        name,
                        path: canonical,
                        baseline_path,
                        variant_path,
                        removed: false,
                    });
                }
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(err),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "could not allocate unique temporary directory",
        ))
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn baseline_path(&self) -> &Path {
        &self.baseline_path
    }

    pub fn variant_path(&self) -> &Path {
        &self.variant_path
    }

    pub fn apply_candidate(
        &self,
        index_sql: &str,
        control: &mut StepControl<'_>,
    ) -> Result<(), ApplyError> {
        apply_create_index(&self.variant_path, index_sql, control)
    }

    pub fn remove(mut self) -> io::Result<()> {
        self.removed = true;
        fs::remove_dir_all(&self.path)
    }
}

impl Drop for WorkDir {
    fn drop(&mut self) {
        if !self.removed {
            let _ = fs::remove_dir_all(&self.path);
            self.removed = true;
        }
    }
}

pub fn prepare_copies(
    database_path: &Path,
    work: &WorkDir,
    needs_variant: bool,
) -> Result<(), PrepareError> {
    let source = Db::open_read_only(database_path).map_err(PrepareError::OpenSource)?;
    let snapshot = source.copy_snapshot_to(work.baseline_path());
    let close = source.close();
    snapshot.map_err(PrepareError::Snapshot)?;
    close.map_err(PrepareError::CloseSource)?;

    if needs_variant {
        copy_baseline_to_variant(work.baseline_path(), work.variant_path())
            .map_err(PrepareError::CopyVariant)?;
    }
    Ok(())
}

pub fn copy_baseline_to_variant(baseline: &Path, variant: &Path) -> io::Result<()> {
    if clone_variant(baseline, variant) {
        return Ok(());
    }
    fs::copy(baseline, variant)?;
    Ok(())
}

pub fn file_size(path: &Path) -> io::Result<u64> {
    Ok(fs::metadata(path)?.len())
}

#[cfg(target_os = "macos")]
fn clone_variant(baseline: &Path, variant: &Path) -> bool {
    use std::ffi::{CString, c_char, c_int};

    unsafe extern "C" {
        fn clonefile(src: *const c_char, dst: *const c_char, flags: c_int) -> c_int;
    }

    let Ok(src) = CString::new(baseline.as_os_str().as_encoded_bytes()) else {
        return false;
    };
    let Ok(dst) = CString::new(variant.as_os_str().as_encoded_bytes()) else {
        return false;
    };
    if unsafe { clonefile(src.as_ptr(), dst.as_ptr(), 0) } == 0 {
        return true;
    }
    let _ = fs::remove_file(variant);
    false
}

#[cfg(not(target_os = "macos"))]
fn clone_variant(_baseline: &Path, _variant: &Path) -> bool {
    false
}

fn random_work_dir_name() -> String {
    let mut bytes = [0u8; WORK_DIR_RANDOM_BYTES];
    fill_random_bytes(&mut bytes);
    let mut out = String::with_capacity(WORK_DIR_PREFIX.len() + WORK_DIR_RANDOM_BYTES * 2);
    out.push_str(WORK_DIR_PREFIX);
    for byte in bytes {
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn fill_random_bytes(out: &mut [u8]) {
    #[cfg(unix)]
    {
        use std::io::Read;
        if let Ok(mut file) = fs::File::open("/dev/urandom")
            && file.read_exact(out).is_ok()
        {
            return;
        }
    }
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut filled = 0usize;
    while filled < out.len() {
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u32(std::process::id());
        hasher.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        hasher.write_u128(nanos);
        let chunk = hasher.finish().to_le_bytes();
        let take = (out.len() - filled).min(chunk.len());
        out[filled..filled + take].copy_from_slice(&chunk[..take]);
        filled += take;
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    use crate::engine::db::{Db, StepControl, create_test_database};
    use crate::sqlite::test_lock;

    use super::{
        WORK_DIR_PREFIX, WorkDir, copy_baseline_to_variant, prepare_copies, temp_parent_path,
        windows_temp_parent,
    };

    fn unique_parent(label: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let dir = std::env::temp_dir().join(format!("qenome-rust-sbx-{pid}-{id}-{label}"));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn temp_parent_helpers_match_zig() {
        assert_eq!(temp_parent_path(None), "/tmp");
        assert_eq!(temp_parent_path(Some("")), "/tmp");
        assert_eq!(temp_parent_path(Some("rel/dir")), "rel/dir");
        assert_eq!(
            windows_temp_parent(Some("C:\\tmp"), Some("C:\\temp"), Some("C:\\profile")),
            Some("C:\\tmp")
        );
        assert_eq!(
            windows_temp_parent(Some(""), Some("C:\\temp"), Some("C:\\profile")),
            Some("C:\\temp")
        );
        assert_eq!(
            windows_temp_parent(None, Some(""), Some("C:\\profile")),
            Some("C:\\profile")
        );
        assert_eq!(windows_temp_parent(None, None, Some("")), None);
    }

    #[test]
    fn workdir_is_private_copies_baseline_applies_only_to_variant_and_cleans_up() {
        let _guard = test_lock();
        let holder = unique_parent("full");
        let source = holder.join("fixture.db");
        create_test_database(
            &source,
            "CREATE TABLE t(a INTEGER, b TEXT); INSERT INTO t VALUES (1, 'x'), (2, 'y');",
        )
        .unwrap();
        let work_parent = holder.join("work");
        std::fs::create_dir_all(&work_parent).unwrap();

        let work = WorkDir::create(&work_parent).unwrap();
        assert!(work.name().starts_with(WORK_DIR_PREFIX));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(work.path()).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700);
        }

        let source_before = std::fs::read(&source).unwrap();
        prepare_copies(&source, &work, true).unwrap();
        let baseline_before = std::fs::read(work.baseline_path()).unwrap();
        let variant_before = std::fs::read(work.variant_path()).unwrap();
        assert!(!baseline_before.is_empty());
        assert_eq!(baseline_before, variant_before);

        let cancel = AtomicBool::new(false);
        let mut control = StepControl::new(0, &cancel);
        work.apply_candidate("CREATE INDEX idx_new ON t(a)", &mut control)
            .unwrap();

        let mut variant_db = Db::open_read_only(work.variant_path()).unwrap();
        let variant_plan = variant_db
            .explain_plan("SELECT a FROM t WHERE a = 1", &[], Some(&mut control))
            .unwrap();
        assert!(
            variant_plan
                .rows
                .iter()
                .any(|r| r.detail.contains("idx_new"))
        );
        variant_db.close().unwrap();

        let mut baseline_db = Db::open_read_only(work.baseline_path()).unwrap();
        let baseline_plan = baseline_db
            .explain_plan("SELECT a FROM t WHERE a = 1", &[], Some(&mut control))
            .unwrap();
        assert!(
            !baseline_plan
                .rows
                .iter()
                .any(|r| r.detail.contains("idx_new"))
        );
        baseline_db.close().unwrap();

        assert_eq!(
            std::fs::read(work.baseline_path()).unwrap(),
            baseline_before
        );
        assert_ne!(std::fs::read(work.variant_path()).unwrap(), variant_before);
        assert_eq!(std::fs::read(&source).unwrap(), source_before);

        let work_path = work.path().to_path_buf();
        work.remove().unwrap();
        assert!(!work_path.exists());
        assert_eq!(std::fs::read_dir(&work_parent).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&holder);
    }

    #[test]
    fn baseline_only_copy_leaves_variant_absent_and_stale_variant_fallback_works() {
        let _guard = test_lock();
        let holder = unique_parent("fallback");
        let source = holder.join("fixture.db");
        create_test_database(
            &source,
            "CREATE TABLE t(a INTEGER); INSERT INTO t VALUES (1);",
        )
        .unwrap();

        let work = WorkDir::create(&holder).unwrap();
        prepare_copies(&source, &work, false).unwrap();
        assert!(work.baseline_path().exists());
        assert!(!work.variant_path().exists());

        std::fs::write(work.variant_path(), b"stale").unwrap();
        copy_baseline_to_variant(work.baseline_path(), work.variant_path()).unwrap();
        assert_eq!(
            std::fs::read(work.baseline_path()).unwrap(),
            std::fs::read(work.variant_path()).unwrap()
        );

        work.remove().unwrap();
        let _ = std::fs::remove_dir_all(&holder);
    }
}
