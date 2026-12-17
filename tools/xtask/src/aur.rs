mod publish;
use crate::{
    github::{ARCH_BINARY, valid_commit, validate_repository},
    process::{execute, read},
};
use anyhow::{Context, Result, bail, ensure};
use std::{ffi::OsString, fs, path::Path, process::Command};
use sha2::{Digest, Sha256};

const HOMEPAGE: &str = "https://giligili.wenmou.top/";
const SOURCE: &str = include_str!("../../../scripts/aur/PKGBUILD");
const BINARY: &str = include_str!("../../../scripts/aur/PKGBUILD.bin");

pub fn run(args: &[OsString]) -> Result<()> {
    let [action, repository, commit, output, rest @ ..] = args else {
        bail!(
            "Usage: xtask aur <deps|build|dry-run|publish> <owner/repository> <commit> <directory> [stable tag]"
        )
    };
    let repository = repository.to_str().context("Invalid repository")?;
    validate_repository(repository)?;
    let commit = commit.to_str().context("Invalid commit")?;
    ensure!(valid_commit(commit), "Invalid commit SHA");
    let output = Path::new(output).canonicalize()?;
    ensure!(output.is_dir(), "Expected a directory");
    let url = format!("https://github.com/{repository}");
    match (action.to_str(), rest) {
        (Some("deps" | "build"), []) => build(&url, commit, &output, action == "deps"),
        (Some("dry-run" | "publish"), [tag]) => publish::run(
            &url,
            commit,
            &output,
            tag.to_str().context("Invalid tag")?,
            action == "dry-run",
        ),
        _ => bail!("Invalid AUR operation or arguments"),
    }
}

fn digest(path: &Path) -> Result<String> {
    let mut hash = Sha256::new();
    std::io::copy(&mut fs::File::open(path)?, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}

fn build(url: &str, commit: &str, output: &Path, deps_only: bool) -> Result<()> {
    let version = env!("CARGO_PKG_VERSION");
    let pkgver = version.replacen('-', "", 1).replace('-', ".");
    let key = std::env::var("GILIGILI_RIFE_PUBLIC_KEY").ok();
    let render = |template: &str| {
        template
            .replace("@homepage@", HOMEPAGE)
            .replace("@repository@", url)
            .replace("@version@", &pkgver)
    };
    let source = render(SOURCE)
        .replace("@rife_key@", &crate::interpolation::recipe_key(key.as_deref())?)
        .replace("@commit@", commit);
    let stage = tempfile::tempdir()?;
    let dir = stage.path();
    fs::write(dir.join("PKGBUILD"), source)?;
    let mut make = Command::new("makepkg");
    make.current_dir(dir).args(["--syncdeps", "--noconfirm"]);
    if deps_only {
        return execute(make.args(["--nobuild", "--noextract"]));
    }
    recipe(dir, &output.join("giligili-aur.tar.gz"))?;
    execute(make.env("ZSTD_CLEVEL", "19"))?;
    let mut packages = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_name().to_string_lossy().ends_with(".pkg.tar.zst") {
            packages.push(entry.path());
        }
    }
    let [package] = packages.as_slice() else {
        bail!("Expected exactly one Arch package")
    };
    let info = read(Command::new("bsdtar").arg("-xOf").arg(package).arg(".PKGINFO"))?;
    let deps = dependencies(&info, &pkgver)?;
    let binary = render(BINARY)
        .replace("@tag_version@", if version == pkgver { "$pkgver" } else { version })
        .replace("@depends@", &deps)
        .replace("@sha256@", &digest(package)?);
    let staging = tempfile::tempdir()?;
    fs::write(staging.path().join("PKGBUILD"), binary)?;
    recipe(staging.path(), &output.join("giligili-bin-aur.tar.gz"))?;
    fs::copy(package, output.join(ARCH_BINARY))?;
    Ok(())
}

fn recipe(directory: &Path, archive: &Path) -> Result<()> {
    let info = read(Command::new("makepkg").current_dir(directory).arg("--printsrcinfo"))?;
    fs::write(directory.join(".SRCINFO"), info)?;
    execute(
        Command::new("tar")
            .current_dir(directory)
            .arg("-czf")
            .arg(archive)
            .args(["PKGBUILD", ".SRCINFO"]),
    )
}

fn fields<'a>(info: &'a str, key: &'a str) -> impl Iterator<Item = &'a str> {
    info.lines().filter_map(move |line| {
        let (name, value) = line.trim().split_once(" = ")?;
        (name == key).then_some(value)
    })
}

fn field<'a>(info: &'a str, key: &'a str) -> Result<&'a str> {
    let mut values = fields(info, key);
    let value = values.next().with_context(|| format!("Missing {key}"))?;
    ensure!(values.next().is_none(), "Duplicate {key}");
    Ok(value)
}

fn dependencies(info: &str, pkgver: &str) -> Result<String> {
    ensure!(
        field(info, "pkgname")? == "giligili"
            && field(info, "pkgver")?.starts_with(&format!("{pkgver}-")),
        "Unexpected Arch package name or version"
    );
    let mut deps = Vec::new();
    for dep in fields(info, "depend") {
        ensure!(
            !dep.is_empty()
                && dep.bytes().enumerate().all(|(i, b)| b.is_ascii_alphanumeric()
                    || b"@._+".contains(&b)
                    || (i > 0 && b":<=>-".contains(&b))),
            "Invalid package dependency"
        );
        deps.push(if dep.contains(['<', '>', '=']) {
            format!("'{dep}'")
        } else {
            dep.to_owned()
        });
    }
    Ok(deps.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checks_arch_identity_and_quotes_version_constraints() -> Result<()> {
        let info = "pkgname = giligili\npkgver = 1.2.3-1\ndepend = libmpv\ndepend = glibc>=2.4";
        assert_eq!(dependencies(info, "1.2.3")?, "libmpv 'glibc>=2.4'");
        assert!(dependencies(info, "1.2").is_err());
        assert!(dependencies(&format!("{info}\ndepend = 'bad'"), "1.2.3").is_err());
        assert!(dependencies(&format!("{info}\npkgver = 1.2.3-1"), "1.2.3").is_err());
        Ok(())
    }
}
