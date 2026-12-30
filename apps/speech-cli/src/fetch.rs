use crate::{Result, print_json};
use flate2::read::GzDecoder;
use speech_models::manifest::{Asset, Manifest};
use std::{
    fs,
    io::{self, Read},
    path::Path,
    time::Duration,
};
use tempfile::NamedTempFile;

const TINYASR: &str = include_str!("../../../models/tinyasr.toml");
const MILI_TTS: &str = include_str!("../../../models/mili-tts.toml");

/// Only the embedded public locks supply URLs. Hugging Face redirects to its CDN.
fn public_lock(supplied: &str) -> Option<(&'static str, u32)> {
    [(TINYASR, 0), (MILI_TTS, 3)]
        .into_iter()
        .find(|(lock, _)| supplied.lines().eq(lock.lines()))
}

pub fn install(path: &Path) -> Result<()> {
    let manifest_path = path.canonicalize()?;
    let supplied = fs::read_to_string(&manifest_path)?;
    let (pinned, max_redirects) = public_lock(&supplied).ok_or(
        "fetch accepts only the pinned manifests models/tinyasr.toml and models/mili-tts.toml",
    )?;
    let root = manifest_path.parent().ok_or("invalid manifest path")?;
    let manifest = Manifest::parse(pinned, root)?;
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .https_only(true)
        .max_redirects(max_redirects)
        .timeout_global(Some(Duration::from_secs(180)))
        .build()
        .into();
    let mut downloaded = 0;
    for asset in manifest.models().iter().flat_map(|m| &m.assets) {
        let dest = root.join(&asset.path);
        let folder = dest.parent().ok_or("invalid asset path")?;
        fs::create_dir_all(folder)?;
        if !folder.canonicalize()?.starts_with(root) || dest.is_symlink() {
            return Err("asset path escaped the model cache".into());
        }
        if dest.try_exists()? {
            asset.verify_file(&dest)?;
            continue;
        }
        let response = agent.get(&asset.source_uri).call()?;
        if !response.status().is_success() {
            return Err("model download failed".into());
        }
        install_asset(asset, &dest, response.into_body().into_reader())?;
        downloaded += 1;
    }
    manifest.verify()?;
    let verified: Vec<_> = manifest.models().iter().map(|m| &m.id).collect();
    print_json(&serde_json::json!({"downloaded":downloaded,"verified":verified}))
}

fn install_asset(asset: &Asset, dest: &Path, input: impl Read) -> Result<()> {
    let mut staged = NamedTempFile::new_in(dest.parent().ok_or("invalid destination")?)?;
    let limit = asset.size_bytes + 1;
    if asset.source_uri.ends_with(".gz") {
        io::copy(&mut GzDecoder::new(input).take(limit), &mut staged)?;
    } else {
        io::copy(&mut input.take(limit), &mut staged)?;
    }
    asset.verify_file(staged.path())?;
    match staged.persist_noclobber(dest) {
        Ok(_) => Ok(()),
        Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => Ok(asset.verify_file(dest)?),
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compression, write::GzEncoder};
    use std::io::Write;

    const FIXTURE_LOCK: &str = include_str!("../../../models/manifest.toml");
    const FIXTURE: &[u8] = include_bytes!("../../../models/synthetic-m0.fixture");

    #[test]
    fn only_pinned_public_locks_are_fetchable_across_line_endings() {
        for (lock, redirects) in [(TINYASR, 0), (MILI_TTS, 3)] {
            let crlf = lock.lines().collect::<Vec<_>>().join("\r\n");
            assert_eq!(public_lock(&crlf), Some((lock, redirects)));
            assert_eq!(public_lock(&lock.replacen("https://", "http://", 1)), None);
        }
        assert_eq!(public_lock(FIXTURE_LOCK), None);
        assert_eq!(
            public_lock(include_str!("../../../models/neutts-mini-1.toml")),
            None
        );
    }

    #[test]
    fn gzip_failure_preserves_existing_files_and_removes_temporary_data() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("fixture");
        let lock = FIXTURE_LOCK.replace(
            "urn:speech-runtime:synthetic-m0",
            "https://example.org/file.gz",
        );
        let manifest = Manifest::parse(&lock, tmp.path()).unwrap();
        let asset = &manifest.models()[0].assets[0];
        let gzip = |bytes: &[u8]| {
            let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
            encoder.write_all(bytes).unwrap();
            encoder.finish().unwrap()
        };
        assert!(install_asset(asset, &dest, gzip(&[0; 1000]).as_slice()).is_err());
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 0);
        install_asset(asset, &dest, gzip(FIXTURE).as_slice()).unwrap();
        assert!(install_asset(asset, &dest, &b"broken"[..]).is_err());
        assert_eq!(fs::read(dest).unwrap(), FIXTURE);
    }

    #[test]
    fn raw_download_is_bounded_verified_and_never_clobbers_a_racing_writer() {
        let tmp = tempfile::tempdir().unwrap();
        let manifest = Manifest::parse(FIXTURE_LOCK, tmp.path()).unwrap();
        let asset = &manifest.models()[0].assets[0];
        let dest = tmp.path().join(&asset.path);
        let mut oversized = io::Cursor::new([0; 1000]);
        assert!(install_asset(asset, &dest, &mut oversized).is_err());
        assert_eq!(oversized.position(), asset.size_bytes + 1);
        assert!(install_asset(asset, &dest, &[0; FIXTURE.len()][..]).is_err());
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 0);

        fs::write(&dest, b"existing").unwrap();
        assert!(install_asset(asset, &dest, FIXTURE).is_err());
        assert_eq!(fs::read(&dest).unwrap(), b"existing");
        fs::remove_file(&dest).unwrap();
        install_asset(asset, &dest, FIXTURE).unwrap();
        install_asset(asset, &dest, FIXTURE).unwrap();
        manifest.verify().unwrap();
    }
}
