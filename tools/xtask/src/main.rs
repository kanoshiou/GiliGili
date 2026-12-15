mod aur;
mod bundle;
mod github;
mod interpolation;
mod mpv;
mod process;
mod store;

use std::{env, path::Path};

use anyhow::{Result, bail};

fn main() -> Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    match args.as_slice() {
        [operation, rest @ ..] if operation == "aur" => aur::run(rest),
        [operation, rest @ ..] if operation == "bundle" => bundle::run(rest),
        [operation, dir] if operation == "build-libmpv" => mpv::build_mpv(Path::new(dir)).map(drop),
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
            "Usage: xtask stage <repository> <branch> <commit> <destination> | xtask store | xtask aur ... | xtask bundle ... | xtask build-libmpv <directory>"
        ),
    }
}
