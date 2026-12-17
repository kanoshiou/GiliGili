use std::{
    fs,
    io::{Cursor, Write},
    path::Path,
};

use anyhow::{Result, ensure, Context};
use base64::{Engine, engine::general_purpose::STANDARD};
use ring::{
    rand,
    signature::{Ed25519KeyPair, KeyPair},
};
use zip::{ZipWriter, write::SimpleFileOptions};

pub fn pack(binary: &Path, source: &Path, target: &Path) -> Result<()> {
    let model = source.join("models/rife-v4.6");
    let mut archive = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default();
    for (name, path) in [
        ("worker", binary.to_owned()),
        ("flownet.param", model.join("flownet.param")),
        ("flownet.bin", model.join("flownet.bin")),
        ("rife-license", source.join("LICENSE")),
        ("ncnn-license", source.join("src/ncnn/LICENSE.txt")),
        ("glslang-license", source.join("src/ncnn/glslang/LICENSE.txt")),
    ] {
        archive.start_file(name, options)?;
        let data = fs::read(&path).with_context(|| format!("Failed to read {}", path.display()))?;
        archive.write_all(&data)?;
    }
    let graph = fs::read_to_string(model.join("flownet.param"))?;
    ensure!(
        graph.lines().nth(1) == Some("215 276")
            && graph.lines().any(|line| line.ends_with("247 326 327"))
            && graph.lines().any(|line| line.ends_with("331 332")),
        "Unexpected RIFE 4.6 flow or mask"
    );
    let mut bytes = archive.finish()?.into_inner();
    let secret = Ed25519KeyPair::generate_pkcs8(&rand::SystemRandom::new())
        .ok()
        .context("Key generation failed")?;
    let key = Ed25519KeyPair::from_pkcs8(secret.as_ref())
        .ok()
        .context("Invalid key")?;
    bytes.extend_from_slice(key.sign(&bytes).as_ref());
    fs::write(target, bytes)?;
    println!("GILIGILI_RIFE_PUBLIC_KEY={}", STANDARD.encode(key.public_key()));
    Ok(())
}

pub fn recipe_key(key: Option<&str>) -> Result<String> {
    let Some(key) = key else {
        return Ok(String::new());
    };
    ensure!(STANDARD.decode(key)?.len() == 32, "Invalid RIFE public key");
    Ok(format!("GILIGILI_RIFE_PUBLIC_KEY={key} "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recipe_only_includes_valid_public_keys() {
        assert_eq!(recipe_key(None).unwrap(), "");
        let key = STANDARD.encode([1; 32]);
        assert_eq!(recipe_key(Some(&key)).unwrap(), format!("GILIGILI_RIFE_PUBLIC_KEY={key} "));
        assert!(recipe_key(Some("AAAA")).is_err());
        assert!(recipe_key(Some(&format!("{key} "))).is_err());
    }
}
