mod aur;
mod bundle;
mod github;
mod interpolation;
mod mpv;
mod process;
mod store;

use std::{env, fs, path::Path};

use anyhow::{Context, Result, bail, ensure};

fn main() -> Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    match args.as_slice() {
        [operation, rest @ ..] if operation == "perf" => process::execute(
            std::process::Command::new(env!("CARGO"))
                .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
                .args(["run", "--quiet", "-p", "bench", "--", "perf"])
                .args(rest),
        ),
        [operation, rest @ ..] if operation == "aur" => aur::run(rest),
        [operation, rest @ ..] if operation == "bundle" => bundle::run(rest),
        [operation, dir] if operation == "build-libmpv" => build_mpv(Path::new(dir)),
        [operation, binary, source, target] if operation == "pack-rife" => {
            interpolation::pack(Path::new(binary), Path::new(source), Path::new(target))
        }
        [operation] if operation == "store" => store::run(),
        [operation, repository, branch, commit, destination] if operation == "stage" => {
            let (Some(repository), Some(branch), Some(commit)) =
                (repository.to_str(), branch.to_str(), commit.to_str())
            else {
                bail!("Repository, branch and commit must be UTF-8.")
            };
            github::stage(repository, branch, commit, Path::new(destination))
        }
        _ => bail!(
            "Usage: xtask perf ... | xtask stage <repository> <branch> <commit> <destination> | xtask store | xtask aur ... | xtask bundle ... | xtask build-libmpv <directory>"
        ),
    }
}

fn build_mpv(directory: &Path) -> Result<()> {
    fs::create_dir_all(directory)?;
    let build = directory.join("build");
    ensure!(!build.try_exists()?, "Use a fresh libmpv build directory");
    let library = mpv::cached_library()?;
    let staging = tempfile::tempdir_in(directory)?;
    for entry in fs::read_dir(library.parent().context("Missing cache directory")?)? {
        let entry = entry?;
        fs::copy(entry.path(), staging.path().join(entry.file_name()))?;
    }
    fs::rename(staging.path(), build)?;
    Ok(())
}
