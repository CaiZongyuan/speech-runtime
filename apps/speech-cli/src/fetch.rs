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

const PUBLIC_ASSETS: &str = include_str!("../../../models/tinyasr.toml");

/// The lock embedded at build time is the sole source of download URLs.
pub fn install(path: &Path) -> Result<()> {
    let manifest_path = path.canonicalize()?;
    if !fs::read_to_string(&manifest_path)?
        .lines()
        .eq(PUBLIC_ASSETS.lines())
    {
        return Err("fetch accepts the pinned public --manifest models/tinyasr.toml only".into());
    }
    let root = manifest_path.parent().ok_or("invalid manifest path")?;
    let manifest = Manifest::parse(PUBLIC_ASSETS, root)?;
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .max_redirects(0)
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
        install_gzip(asset, &dest, response.into_body().into_reader())?;
        downloaded += 1;
    }
    manifest.verify()?;
    print_json(&serde_json::json!({"downloaded":downloaded,"verified":["tinyasr-zh","tinyasr-en"]}))
}

fn install_gzip(asset: &Asset, dest: &Path, input: impl Read) -> Result<()> {
    let mut staged = NamedTempFile::new_in(dest.parent().ok_or("invalid destination")?)?;
    let mut source = GzDecoder::new(input).take(asset.size_bytes + 1);
    io::copy(&mut source, &mut staged)?;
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

    #[test]
    fn failure_preserves_existing_files_and_removes_temporary_data() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("fixture");
        let manifest =
            Manifest::parse(include_str!("../../../models/manifest.toml"), tmp.path()).unwrap();
        let asset = &manifest.models()[0].assets[0];
        let gzip = |bytes: &[u8]| {
            let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
            encoder.write_all(bytes).unwrap();
            encoder.finish().unwrap()
        };
        assert!(install_gzip(asset, &dest, gzip(&[0; 1000]).as_slice()).is_err());
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 0);
        let bytes = include_bytes!("../../../models/synthetic-m0.fixture");
        install_gzip(asset, &dest, gzip(bytes).as_slice()).unwrap();
        assert!(install_gzip(asset, &dest, &b"broken"[..]).is_err());
        assert_eq!(fs::read(dest).unwrap(), bytes);
    }
}
