use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io,
    num::NonZeroU64,
    path::Path,
    process::{Command, Stdio},
};

use anyhow::{Context as _, Result, bail, ensure};
use serde::{Deserialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};

const WORKFLOW: &str = "release.yml";
pub const MSIX_NAME: &str = "giligili-windows-x64.msix";

pub(crate) const ARCH_BINARY: &str = "giligili-arch-x64.pkg.tar.zst";

const RELEASE_ARTIFACTS: [(&str, &str); 8] = [
    (ARCH_BINARY, "release"),
    ("rife-linux-x64.ggf", "release"),
    ("rife-windows-x64.ggf", "release"),
    ("giligili-aur.tar.gz", "aur"),
    ("giligili-bin-aur.tar.gz", "aur"),
    ("giligili-linux-x64.AppImage", "release"),
    ("giligili-macos-arm64.dmg", "release"),
    ("giligili-windows-x64.exe", "release"),
];

#[derive(Deserialize)]
struct RunsPage {
    workflow_runs: Vec<Run>,
}

#[derive(Deserialize)]
struct Repository {
    full_name: String,
}

#[derive(Deserialize)]
struct Run {
    id: NonZeroU64,
    run_attempt: NonZeroU64,
    path: String,
    event: String,
    status: String,
    conclusion: Option<String>,
    head_branch: Option<String>,
    head_sha: String,
    head_repository: Option<Repository>,
}

impl Run {
    fn matches(&self, repository: &str, branch: &str) -> bool {
        self.path.strip_prefix(".github/workflows/") == Some(WORKFLOW)
            && self.event == "workflow_dispatch"
            && self.status == "completed"
            && self.conclusion.as_deref() == Some("success")
            && self.head_branch.as_deref() == Some(branch)
            && valid_commit(&self.head_sha)
            && self
                .head_repository
                .as_ref()
                .is_some_and(|head| head.full_name == repository)
    }
}

#[derive(Deserialize)]
struct ArtifactsPage {
    artifacts: Vec<Artifact>,
}

#[derive(Deserialize)]
struct Artifact {
    name: String,
    id: Option<NonZeroU64>,
    size_in_bytes: Option<NonZeroU64>,
    expired: Option<bool>,
    digest: Option<String>,
}

struct VerifiedMetadata<'a> {
    id: NonZeroU64,
    size: NonZeroU64,
    digest: &'a str,
}

impl Artifact {
    fn metadata(&self) -> Result<VerifiedMetadata<'_>> {
        let invalid = || format!("Invalid metadata for {}.", self.name);
        ensure!(
            self.expired == Some(false),
            "Artifact is expired or missing expiration status: {}.",
            self.name
        );
        let id = self.id.with_context(invalid)?;
        let size = self.size_in_bytes.with_context(invalid)?;
        let digest = self
            .digest
            .as_deref()
            .and_then(|value| value.strip_prefix("sha256:"))
            .filter(|value| value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .with_context(invalid)?;
        Ok(VerifiedMetadata { id, size, digest })
    }
}

pub(crate) fn valid_commit(commit: &str) -> bool {
    commit.len() == 40
        && commit
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub(crate) fn validate_repository(repository: &str) -> Result<()> {
    let valid_segment = |value: &str| {
        !value.is_empty()
            && value != "."
            && value != ".."
            && value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
    };
    ensure!(
        repository
            .split_once('/')
            .is_some_and(|(owner, name)| valid_segment(owner) && valid_segment(name)),
        "Expected a GitHub repository in owner/name form."
    );
    Ok(())
}

struct GitHub<'a> {
    repository: &'a str,
    branch: &'a str,
}

impl<'a> GitHub<'a> {
    fn new(repository: &'a str, branch: &'a str) -> Result<Self> {
        validate_repository(repository)?;
        ensure!(!branch.is_empty(), "Expected a GitHub branch.");
        Ok(Self { repository, branch })
    }

    fn api(&self, path: &str) -> Command {
        let mut command = Command::new("gh");
        command.args(["api", "--method", "GET", &format!("repos/{}/{path}", self.repository)]);
        command
    }

    fn latest_run(&self, commit: &str) -> Result<Run> {
        ensure!(valid_commit(commit), "Expected a Git commit SHA.");
        let mut command = self.api(&format!("actions/workflows/{WORKFLOW}/runs"));
        command.args([
            "--paginate",
            "--slurp",
            "-f",
            "event=workflow_dispatch",
            "-f",
            "status=success",
            "-f",
            &format!("branch={}", self.branch),
            "-f",
            &format!("head_sha={commit}"),
            "-f",
            "per_page=100",
        ]);
        let pages: Vec<RunsPage> = json(command, "listing release build runs")?;
        pages
            .into_iter()
            .flat_map(|page| page.workflow_runs)
            .filter(|run| run.head_sha == commit && run.matches(self.repository, self.branch))
            .max_by_key(|run| run.id)
            .with_context(|| format!("No successful manual build for {commit} on {}.", self.branch))
    }

    fn run(&self, id: NonZeroU64) -> Result<Run> {
        let run: Run = json(self.api(&format!("actions/runs/{id}")), "reading the release build run")?;
        ensure!(
            run.id == id && run.matches(self.repository, self.branch),
            "Run {id} is not a successful release build from {}.",
            self.branch
        );
        Ok(run)
    }

    fn confirm(&self, run: &Run) -> Result<()> {
        let current = self.run(run.id)?;
        ensure!(
            current.run_attempt == run.run_attempt && current.head_sha == run.head_sha,
            "Run {} changed while downloading its artifacts.",
            run.id
        );
        Ok(())
    }

    fn artifacts(&self, run: &Run) -> Result<Vec<Artifact>> {
        let mut command = self.api(&format!("actions/runs/{}/artifacts?per_page=100", run.id));
        command.args(["--paginate", "--slurp"]);
        let pages: Vec<ArtifactsPage> = json(command, "listing release build artifacts")?;
        Ok(pages.into_iter().flat_map(|page| page.artifacts).collect())
    }

    fn download(&self, name: &str, target: &Path, metadata: VerifiedMetadata<'_>) -> Result<()> {
        let file = File::create_new(target).with_context(|| format!("Creating {name}."))?;
        let status = self
            .api(&format!("actions/artifacts/{}/zip", metadata.id))
            .stdout(file)
            .status()
            .with_context(|| format!("Downloading {name}."))?;
        ensure!(status.success(), "Downloading {name} failed ({status}).");
        let mut file = File::open(target)?;
        let mut digest = Sha256::new();
        let size = io::copy(&mut file, &mut digest)?;
        ensure!(size == metadata.size.get(), "Size mismatch for {name}.");
        ensure!(
            format!("{:x}", digest.finalize()).eq_ignore_ascii_case(metadata.digest),
            "SHA-256 mismatch for {name}."
        );
        Ok(())
    }
}

fn output(mut command: Command, operation: &str) -> Result<Vec<u8>> {
    let output = command
        .stderr(Stdio::inherit())
        .output()
        .with_context(|| format!("GitHub: {operation}"))?;
    ensure!(output.status.success(), "GitHub: {operation} failed ({}).", output.status);
    Ok(output.stdout)
}

fn json<T: DeserializeOwned>(command: Command, operation: &str) -> Result<T> {
    serde_json::from_slice(&output(command, operation)?)
        .with_context(|| format!("Invalid GitHub response when {operation}."))
}

fn release_metadata(artifacts: &[Artifact]) -> Result<HashMap<&str, VerifiedMetadata<'_>>> {
    ensure!(
        artifacts.len() == RELEASE_ARTIFACTS.len() + 1,
        "Unexpected set of release build artifacts."
    );
    let mut ids = HashSet::new();
    let mut by_name = HashMap::new();
    for artifact in artifacts {
        let metadata = artifact.metadata()?;
        ensure!(ids.insert(metadata.id), "Duplicate release build artifact ID.");
        ensure!(
            by_name.insert(artifact.name.as_str(), metadata).is_none(),
            "Duplicate release build artifact name: {}.",
            artifact.name
        );
    }
    ensure!(
        by_name.contains_key(MSIX_NAME)
            && RELEASE_ARTIFACTS.iter().all(|(name, _)| by_name.contains_key(name)),
        "Unexpected set of release build artifacts."
    );
    Ok(by_name)
}

pub fn stage(repository: &str, branch: &str, commit: &str, destination: &Path) -> Result<()> {
    fn check_destination(destination: &Path) -> Result<()> {
        match fs::symlink_metadata(destination) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error).with_context(|| format!("Checking {}.", destination.display())),
            Ok(_) => bail!("Destination already exists: {}.", destination.display()),
        }
    }

    ensure!(destination.file_name().is_some(), "Expected a staging destination directory.");
    check_destination(destination)?;
    let github = GitHub::new(repository, branch)?;
    let run = github.latest_run(commit)?;
    eprintln!("Using build run {}, attempt {}, for {commit}.", run.id, run.run_attempt);
    let artifacts = github.artifacts(&run)?;
    let mut metadata = release_metadata(&artifacts)?;
    let parent = destination
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let temp = tempfile::Builder::new()
        .prefix(".giligili-release-")
        .tempdir_in(parent)?;
    let staging = temp.path().join("packages");
    for (name, directory) in RELEASE_ARTIFACTS {
        let folder = staging.join(directory);
        fs::create_dir_all(&folder)?;
        github.download(
            name,
            &folder.join(name),
            metadata.remove(name).context("Missing release artifact.")?,
        )?;
    }
    github.confirm(&run)?;
    check_destination(destination)?;
    fs::rename(&staging, destination)
        .with_context(|| format!("Staging packages in {}.", destination.display()))?;
    println!("{}:{}", run.id, run.run_attempt);
    Ok(())
}

pub fn fetch_msix(
    repository: &str,
    branch: &str,
    id: NonZeroU64,
    expected_attempt: Option<NonZeroU64>,
    destination: &Path,
) -> Result<Vec<u8>> {
    let github = GitHub::new(repository, branch)?;
    let run = github.run(id)?;
    ensure!(
        expected_attempt.is_none_or(|expected| expected == run.run_attempt),
        "Run {id} is no longer at its expected attempt."
    );
    let artifacts = github.artifacts(&run)?;
    let mut packages = artifacts.iter().filter(|artifact| artifact.name == MSIX_NAME);
    let package = packages
        .next()
        .with_context(|| format!("Run {id} lacks {MSIX_NAME}."))?;
    ensure!(packages.next().is_none(), "Run {id} has multiple {MSIX_NAME} artifacts.");
    github.download(MSIX_NAME, destination, package.metadata()?)?;
    github.confirm(&run)?;
    let mut command = github.api(&format!("contents/Cargo.toml?ref={}", run.head_sha));
    command.args(["-H", "Accept: application/vnd.github.raw+json"]);
    output(command, "reading the build workspace manifest")
}
