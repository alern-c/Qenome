pub mod config;
pub mod migrations;

use std::fmt::Write;
use std::fs;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};

use crate::d1::config::{
    DEFAULT_MIGRATIONS_DIR, DEFAULT_MIGRATIONS_TABLE, Entry, Parse, parse_jsonc, parse_toml,
};

pub const LOCAL_ENGINE_SQLITE_VERSION: &str = "3.54.1";
const NAMESPACE: &str = "miniflare-D1DatabaseObject";
pub const CONFIG_NAMES: [&str; 3] = ["wrangler.toml", "wrangler.jsonc", "wrangler.json"];
pub const MAX_CONFIG_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    ConfigNotFound,
    ConfigAmbiguous,
    ConfigUnreadable,
    ConfigUnsupported,
    ConfigInvalid,
    BindingNotFound,
    BindingAmbiguous,
    DatabaseIdMissing,
    LocalFileMissing,
    LocalFileUnreadable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub kind: Kind,
    pub binding: String,
    pub config_path: String,
    pub local_path: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub binding: String,
    pub config_path: PathBuf,
    pub database_id: String,
    pub local_path: PathBuf,
    pub migrations_dir: String,
    pub migrations_table: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Resolved(Resolved),
    Failure(Failure),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConfigFormat {
    Toml,
    Jsonc,
}

pub fn resolve(base_dir: &Path, binding: &str, config_option: Option<&str>) -> Outcome {
    let config_rel = match config_option {
        Some(given) => given.to_string(),
        None => match discover_configs(base_dir) {
            Ok(names) if names.is_empty() => {
                return Outcome::Failure(Failure {
                    kind: Kind::ConfigNotFound,
                    binding: binding.to_string(),
                    config_path: String::new(),
                    local_path: String::new(),
                    detail: String::new(),
                });
            }
            Ok(names) if names.len() > 1 => {
                return Outcome::Failure(Failure {
                    kind: Kind::ConfigAmbiguous,
                    binding: binding.to_string(),
                    config_path: String::new(),
                    local_path: String::new(),
                    detail: names.join(", "),
                });
            }
            Ok(mut names) => names.remove(0),
            Err((name, detail)) => {
                return Outcome::Failure(Failure {
                    kind: Kind::ConfigUnreadable,
                    binding: binding.to_string(),
                    config_path: name,
                    local_path: String::new(),
                    detail,
                });
            }
        },
    };

    let Some(format) = config_format(&config_rel) else {
        return Outcome::Failure(Failure {
            kind: Kind::ConfigUnsupported,
            binding: binding.to_string(),
            config_path: config_rel,
            local_path: String::new(),
            detail: String::new(),
        });
    };

    let config_full = resolve_under(base_dir, Path::new(&config_rel));
    let text = match read_limited(&config_full, MAX_CONFIG_BYTES) {
        Ok(text) => text,
        Err(ReadLimitedError::TooLarge) => {
            return Outcome::Failure(Failure {
                kind: Kind::ConfigInvalid,
                binding: binding.to_string(),
                config_path: config_rel,
                local_path: String::new(),
                detail: "the file is larger than 1 MiB".to_string(),
            });
        }
        Err(ReadLimitedError::Io(err)) => {
            return Outcome::Failure(Failure {
                kind: Kind::ConfigUnreadable,
                binding: binding.to_string(),
                config_path: config_rel,
                local_path: String::new(),
                detail: err.to_string(),
            });
        }
    };

    let parsed = match format {
        ConfigFormat::Toml => parse_toml(&text),
        ConfigFormat::Jsonc => parse_jsonc(&text),
    };
    let entries = match parsed {
        Parse::Entries(entries) => entries,
        Parse::Invalid(reason) => {
            return Outcome::Failure(Failure {
                kind: Kind::ConfigInvalid,
                binding: binding.to_string(),
                config_path: config_rel,
                local_path: String::new(),
                detail: reason,
            });
        }
    };

    let mut matched: Option<&Entry> = None;
    let mut matches = 0usize;
    for entry in &entries {
        if entry.binding.as_deref() == Some(binding) {
            matched = Some(entry);
            matches += 1;
        }
    }
    if matches == 0 {
        return Outcome::Failure(Failure {
            kind: Kind::BindingNotFound,
            binding: binding.to_string(),
            config_path: config_rel,
            local_path: String::new(),
            detail: binding_list(&entries),
        });
    }
    if matches > 1 {
        return Outcome::Failure(Failure {
            kind: Kind::BindingAmbiguous,
            binding: binding.to_string(),
            config_path: config_rel,
            local_path: String::new(),
            detail: format!("{matches} entries use this name"),
        });
    }

    let entry = matched.expect("matched entry exists when matches == 1");
    let Some(database_id) = entry
        .preview_database_id
        .as_deref()
        .or(entry.database_id.as_deref())
    else {
        return Outcome::Failure(Failure {
            kind: Kind::DatabaseIdMissing,
            binding: binding.to_string(),
            config_path: config_rel,
            local_path: String::new(),
            detail: String::new(),
        });
    };

    let file_name = local_file_name(database_id);
    let local_rel = local_database_path(Path::new(&config_rel), &file_name);
    let local_full = resolve_under(base_dir, &local_rel);
    if let Err(err) = fs::File::open(&local_full) {
        let kind = if err.kind() == ErrorKind::NotFound {
            Kind::LocalFileMissing
        } else {
            Kind::LocalFileUnreadable
        };
        return Outcome::Failure(Failure {
            kind,
            binding: binding.to_string(),
            config_path: config_rel,
            local_path: local_rel.to_string_lossy().into_owned(),
            detail: err.to_string(),
        });
    }

    Outcome::Resolved(Resolved {
        binding: binding.to_string(),
        config_path: PathBuf::from(config_rel),
        database_id: database_id.to_string(),
        local_path: local_rel,
        migrations_dir: entry
            .migrations_dir
            .clone()
            .unwrap_or_else(|| DEFAULT_MIGRATIONS_DIR.to_string()),
        migrations_table: entry
            .migrations_table
            .clone()
            .unwrap_or_else(|| DEFAULT_MIGRATIONS_TABLE.to_string()),
    })
}

fn resolve_under(base_dir: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        base_dir.join(path)
    }
}

fn discover_configs(base_dir: &Path) -> Result<Vec<String>, (String, String)> {
    let mut names = Vec::new();
    for name in CONFIG_NAMES {
        match fs::File::open(base_dir.join(name)) {
            Ok(_) => names.push(name.to_string()),
            Err(err) if err.kind() == ErrorKind::NotFound => continue,
            Err(err) => return Err((name.to_string(), err.to_string())),
        }
    }
    Ok(names)
}

enum ReadLimitedError {
    TooLarge,
    Io(std::io::Error),
}

fn read_limited(path: &Path, limit: usize) -> Result<String, ReadLimitedError> {
    let file = fs::File::open(path).map_err(ReadLimitedError::Io)?;
    let mut buf = Vec::new();
    let mut limited = file.take((limit + 1) as u64);
    limited
        .read_to_end(&mut buf)
        .map_err(ReadLimitedError::Io)?;
    if buf.len() > limit {
        return Err(ReadLimitedError::TooLarge);
    }
    String::from_utf8(buf)
        .map_err(|err| ReadLimitedError::Io(std::io::Error::new(ErrorKind::InvalidData, err)))
}

fn config_format(path: &str) -> Option<ConfigFormat> {
    match Path::new(path).extension().and_then(|ext| ext.to_str()) {
        Some("toml") => Some(ConfigFormat::Toml),
        Some("jsonc" | "json") => Some(ConfigFormat::Jsonc),
        _ => None,
    }
}

fn binding_list(entries: &[Entry]) -> String {
    let names: Vec<&str> = entries
        .iter()
        .filter_map(|entry| entry.binding.as_deref())
        .collect();
    if names.is_empty() {
        return "the config has no top-level d1_databases entries".to_string();
    }
    format!("known bindings: {}", names.join(", "))
}

pub fn local_file_name(database_id: &str) -> String {
    let key = sha256(NAMESPACE.as_bytes());
    let first = hmac_sha256(&key, database_id.as_bytes());
    let second = hmac_sha256(&key, &first[..16]);
    let mut id = [0u8; 32];
    id[..16].copy_from_slice(&first[..16]);
    id[16..].copy_from_slice(&second[..16]);
    let mut out = String::with_capacity(64 + 7);
    for byte in id {
        let _ = write!(out, "{byte:02x}");
    }
    out.push_str(".sqlite");
    out
}

pub fn local_database_path(config_path: &Path, file_name: &str) -> PathBuf {
    let suffix = Path::new(".wrangler")
        .join("state")
        .join("v3")
        .join("d1")
        .join(NAMESPACE)
        .join(file_name);
    match config_path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(suffix),
        _ => suffix,
    }
}

fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    let mut key_block = [0u8; 64];
    if key.len() > 64 {
        let hashed = sha256(key);
        key_block[..32].copy_from_slice(&hashed);
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }
    let mut inner = Vec::with_capacity(64 + message.len());
    for byte in key_block {
        inner.push(byte ^ 0x36);
    }
    inner.extend_from_slice(message);
    let inner_hash = sha256(&inner);

    let mut outer = [0u8; 64 + 32];
    for (index, byte) in key_block.iter().enumerate() {
        outer[index] = byte ^ 0x5c;
    }
    outer[64..].copy_from_slice(&inner_hash);
    sha256(&outer)
}

fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity((data.len() + 9).div_ceil(64) * 64);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    let mut w = [0u32; 64];
    for chunk in padded.as_chunks::<64>().0 {
        for (index, word) in w.iter_mut().enumerate().take(16) {
            let offset = index * 4;
            *word = u32::from_be_bytes([
                chunk[offset],
                chunk[offset + 1],
                chunk[offset + 2],
                chunk[offset + 3],
            ]);
        }
        for index in 16..64 {
            let s0 = w[index - 15].rotate_right(7)
                ^ w[index - 15].rotate_right(18)
                ^ (w[index - 15] >> 3);
            let s1 = w[index - 2].rotate_right(17)
                ^ w[index - 2].rotate_right(19)
                ^ (w[index - 2] >> 10);
            w[index] = w[index - 16]
                .wrapping_add(s0)
                .wrapping_add(w[index - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for index in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[index])
                .wrapping_add(w[index]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut digest = [0u8; 32];
    for (index, word) in h.iter().enumerate() {
        digest[index * 4..(index + 1) * 4].copy_from_slice(&word.to_be_bytes());
    }
    digest
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::{Kind, NAMESPACE, Outcome, local_database_path, local_file_name, resolve};
    use crate::d1::config::{DEFAULT_MIGRATIONS_DIR, DEFAULT_MIGRATIONS_TABLE};

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new() -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir =
                std::env::temp_dir().join(format!("qenome-d1-test-{}-{id}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self {
                path: fs::canonicalize(&dir).unwrap(),
            }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn add_local_database(dir: &Path, database_id: &str) {
        let rel = local_database_path(Path::new("wrangler.toml"), &local_file_name(database_id));
        let full = dir.join(rel);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, b"").unwrap();
    }

    #[test]
    fn local_file_name_matches_wrangler_hash() {
        assert_eq!(
            local_file_name("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee"),
            "b4b7ee9bc0328fad0039fd55bcee866dbb7978adad944643b49c9071c8746c37.sqlite"
        );
        assert_eq!(
            local_file_name("11111111-2222-3333-4444-555555555555"),
            "f023adf8de81e80d62670e09f086149af129cccda34c51f26517069258c53e8c.sqlite"
        );
    }

    #[test]
    fn local_path_sits_beside_config_file() {
        let same = local_database_path(Path::new("wrangler.toml"), "x.sqlite");
        assert_eq!(
            same,
            Path::new(".wrangler/state/v3/d1")
                .join(NAMESPACE)
                .join("x.sqlite")
        );
        let elsewhere = local_database_path(Path::new("../proj/wrangler.jsonc"), "x.sqlite");
        assert_eq!(
            elsewhere,
            Path::new("../proj/.wrangler/state/v3/d1")
                .join(NAMESPACE)
                .join("x.sqlite")
        );
    }

    #[test]
    fn resolve_finds_local_database_from_toml_and_jsonc() {
        let tmp = TempDir::new();
        let db_id = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
        fs::write(
            tmp.path().join("wrangler.toml"),
            "name = \"app\"\n[[d1_databases]]\nbinding = \"DB\"\ndatabase_id = \"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee\"\n",
        )
        .unwrap();
        add_local_database(tmp.path(), db_id);

        let Outcome::Resolved(resolved) = resolve(tmp.path(), "DB", None) else {
            panic!("expected resolved");
        };
        assert_eq!(resolved.binding, "DB");
        assert_eq!(resolved.config_path, Path::new("wrangler.toml"));
        assert_eq!(resolved.database_id, db_id);
        assert_eq!(resolved.migrations_dir, DEFAULT_MIGRATIONS_DIR);
        assert_eq!(resolved.migrations_table, DEFAULT_MIGRATIONS_TABLE);

        let tmp2 = TempDir::new();
        let preview_id = "11111111-2222-3333-4444-555555555555";
        fs::write(
            tmp2.path().join("wrangler.jsonc"),
            "{ \"d1_databases\": [ { \"binding\": \"DB\", \"preview_database_id\": \"11111111-2222-3333-4444-555555555555\", \"migrations_dir\": \"db/migrations\", \"migrations_table\": \"app_migrations\" }, ], }\n",
        )
        .unwrap();
        add_local_database(tmp2.path(), preview_id);

        let Outcome::Resolved(resolved2) = resolve(tmp2.path(), "DB", None) else {
            panic!("expected resolved");
        };
        assert_eq!(resolved2.config_path, Path::new("wrangler.jsonc"));
        assert_eq!(resolved2.database_id, preview_id);
        assert_eq!(resolved2.migrations_dir, "db/migrations");
        assert_eq!(resolved2.migrations_table, "app_migrations");
    }

    #[test]
    fn resolve_reports_expected_failure_kinds() {
        let empty = TempDir::new();
        let Outcome::Failure(f) = resolve(empty.path(), "DB", None) else {
            panic!("expected failure");
        };
        assert_eq!(f.kind, Kind::ConfigNotFound);

        let amb = TempDir::new();
        fs::write(amb.path().join("wrangler.toml"), "name = \"app\"\n").unwrap();
        fs::write(amb.path().join("wrangler.jsonc"), "{}\n").unwrap();
        let Outcome::Failure(f) = resolve(amb.path(), "DB", None) else {
            panic!("expected failure");
        };
        assert_eq!(f.kind, Kind::ConfigAmbiguous);

        let missing = TempDir::new();
        fs::write(
            missing.path().join("wrangler.toml"),
            "[[d1_databases]]\nbinding = \"OTHER\"\ndatabase_id = \"x\"\n",
        )
        .unwrap();
        let Outcome::Failure(f) = resolve(missing.path(), "DB", None) else {
            panic!("expected failure");
        };
        assert_eq!(f.kind, Kind::BindingNotFound);
        assert!(f.detail.contains("OTHER"));

        let missing_local = TempDir::new();
        fs::write(
            missing_local.path().join("wrangler.json"),
            "{\"d1_databases\":[{\"binding\":\"DB\",\"database_id\":\"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee\"}]}",
        )
        .unwrap();
        let Outcome::Failure(f) = resolve(missing_local.path(), "DB", None) else {
            panic!("expected failure");
        };
        assert_eq!(f.kind, Kind::LocalFileMissing);
    }
}
