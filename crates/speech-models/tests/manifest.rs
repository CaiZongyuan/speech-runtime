#![cfg(all(feature = "manifest", not(target_family = "wasm")))]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use speech_models::manifest::{Manifest, ManifestError};

const LOCK: &str = include_str!("../../../models/manifest.toml");
const FIXTURE: &[u8] = include_bytes!("../../../models/synthetic-m0.fixture");

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(format!(
                "manifest-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
        fs::create_dir_all(dir.parent().unwrap()).unwrap();
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn read(&self, text: &str) -> Result<Manifest, ManifestError> {
        let path = self.0.join("manifest.toml");
        fs::write(&path, text).unwrap();
        Manifest::read(path)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn checked_in_synthetic_lock_verifies_and_supplies_registry_identity() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../models/manifest.toml");
    let manifest = Manifest::read(path).unwrap();
    manifest.verify().unwrap();
    let model = &manifest.models()[0];
    assert!(model.synthetic);
    assert_eq!(model.id, "synthetic-m0");
    let key = model.key("test");
    assert_eq!(key.asset_hashes["fixture"], model.assets[0].sha256);
    assert_eq!(key.engine_revision, model.engine_revision);
    assert_eq!(key.load_config, "test");
}

#[test]
fn listing_is_offline_and_verification_distinguishes_missing_size_and_digest_errors() {
    let fixture = Fixture::new();
    let manifest = fixture.read(LOCK).unwrap();
    assert_eq!(manifest.models().len(), 1);
    assert!(matches!(manifest.verify(), Err(ManifestError::Io { .. })));
    let path = fixture.0.join("synthetic-m0.fixture");
    fs::write(&path, b"truncated").unwrap();
    assert!(matches!(
        manifest.verify(),
        Err(ManifestError::Size { actual: 9, .. })
    ));
    fs::write(&path, vec![0; FIXTURE.len()]).unwrap();
    assert!(matches!(
        manifest.verify(),
        Err(ManifestError::Sha256 { .. })
    ));
    fs::write(&path, FIXTURE).unwrap();
    manifest.verify().unwrap();
}

#[test]
fn verification_covers_the_last_partial_buffer() {
    let fixture = Fixture::new();
    let lock = LOCK
        .replace("size_bytes = 44", "size_bytes = 16385")
        .replace(
            "sha256 = ",
            "sha256 = '4465d89da4f7f71b0ce211c9a63e834aa9c869358b85a9a64a9988eea3d6b7f0' #",
        );
    let manifest = fixture.read(&lock).unwrap();
    let path = fixture.0.join("synthetic-m0.fixture");
    let mut bytes = vec![0; 16385];
    fs::write(&path, &bytes).unwrap();
    manifest.verify().unwrap();
    *bytes.last_mut().unwrap() = 1;
    fs::write(&path, &bytes).unwrap();
    assert!(matches!(
        manifest.verify(),
        Err(ManifestError::Sha256 { .. })
    ));
}

#[test]
fn auxiliary_assets_are_required_and_have_distinct_roles() {
    let fixture = Fixture::new();
    let asset = &LOCK[LOCK.find("[[models.assets]]").unwrap()..];
    let duplicate = format!("{LOCK}\n{asset}");
    assert!(matches!(
        fixture.read(&duplicate),
        Err(ManifestError::Invalid(_))
    ));
    let aux = asset
        .replace("synthetic-m0.fixture", "vad.fixture")
        .replace(r#"role = "fixture""#, r#"role = "vad""#);
    let manifest = fixture.read(&format!("{LOCK}\n{aux}")).unwrap();
    fs::write(fixture.0.join("synthetic-m0.fixture"), FIXTURE).unwrap();
    assert!(matches!(manifest.verify(), Err(ManifestError::Io { .. })));
    fs::write(fixture.0.join("vad.fixture"), FIXTURE).unwrap();
    manifest.verify().unwrap();
    assert_eq!(manifest.models()[0].key("").asset_hashes.len(), 2);
}

#[test]
fn malformed_locks_and_nonlocal_paths_are_rejected_at_read_time() {
    let fixture = Fixture::new();
    assert!(matches!(
        fixture.read("not toml"),
        Err(ManifestError::Parse(_))
    ));
    let models = &LOCK[LOCK.find("[[models]]").unwrap()..];
    for invalid in [
        LOCK.replace("schema_version = 1", "schema_version = 2"),
        LOCK.replace("sha256 = ", "sha256 = 'short' #"),
        LOCK.replace("sample_rate_hz = 24000", "sample_rate_hz = 0"),
        LOCK.replace("MIT", ""),
        format!("{LOCK}\n{models}"),
    ] {
        assert!(matches!(
            fixture.read(&invalid),
            Err(ManifestError::Invalid(_))
        ));
    }
    for path in [
        "",
        "../outside",
        "nested/../../outside",
        "/outside",
        "C:/outside",
        "https://invalid.example/asset",
    ] {
        let invalid = LOCK.replace("synthetic-m0.fixture", path);
        assert!(
            matches!(fixture.read(&invalid), Err(ManifestError::Invalid(_))),
            "{path}"
        );
    }
}

#[cfg(unix)]
#[test]
fn symlinks_cannot_escape_the_manifest_directory() {
    let fixture = Fixture::new();
    let external = Fixture::new();
    let source = external.0.join("outside");
    fs::write(&source, FIXTURE).unwrap();
    std::os::unix::fs::symlink(source, fixture.0.join("synthetic-m0.fixture")).unwrap();
    assert!(matches!(
        fixture.read(LOCK).unwrap().verify(),
        Err(ManifestError::Invalid(_))
    ));
}
