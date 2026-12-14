use std::{
    collections::BTreeMap,
    env, fmt,
    fs::File,
    io::{self, Read as _},
    num::NonZeroU64,
    path::Path,
    str::FromStr,
    time::Duration,
};

use anyhow::{Context as _, Result, bail, ensure};
use reqwest::{
    Method, Url,
    blocking::{Body, Client, RequestBuilder, Response},
    header::CONTENT_LENGTH,
    redirect::Policy,
};
use roxmltree::Document;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

use crate::github::{self, MSIX_NAME};

const PRODUCT_ID: &str = "9NWJWFPPWDZQ";
const STORE_API: &str = "https://manage.devcenter.microsoft.com";
const BRANCH: &str = "main";
const ARCHITECTURE: &str = "x64";
const APPX_NAMESPACE: &str = "http://schemas.microsoft.com/appx/manifest/foundation/windows10";
const APPX_MANIFEST: &str = "AppxManifest.xml";
const MANIFEST_TEMPLATE: &str = include_str!("../../../scripts/windows/AppxManifest.xml");

pub fn run() -> Result<()> {
    let submit = match setting("STORE_OPERATION")?.as_str() {
        "check-store" => false,
        "submit-store" => true,
        _ => bail!("Choose check-store or submit-store."),
    };
    let source = run_number("STORE_SOURCE_BUILD_RUN_ID")?;
    let attempt = run_number("STORE_SOURCE_BUILD_RUN_ATTEMPT")?;
    let resume = run_number("STORE_RESUME_SUBMISSION_ID")?.map(|id| id.to_string());
    ensure!(resume.is_none() || submit, "Resuming a draft requires submit-store.");
    ensure!(
        attempt.is_none() || source.is_some(),
        "An expected attempt requires a source build run ID."
    );
    if submit {
        ensure!(
            env::var("GITHUB_REF").as_deref() == Ok("refs/heads/main") && source.is_some(),
            "submit-store requires the main branch and a source build run ID."
        );
    }
    let credentials = Credentials::read()?;
    let template = ManifestIdentity::parse(MANIFEST_TEMPLATE)?;
    let staging = tempfile::Builder::new().prefix("giligili-store-").tempdir()?;
    let package = staging.path().join(MSIX_NAME);
    let version = source
        .map(|id| {
            let manifest =
                github::fetch_msix(&setting("GITHUB_REPOSITORY")?, BRANCH, id, attempt, &package)?;
            let version = MsixVersion::from_cargo_manifest(&manifest)?;
            template.verify_package(&package, version)?;
            println!("Verified {MSIX_NAME} from run {id} with version {version}.");
            Ok::<_, anyhow::Error>(version)
        })
        .transpose()?;

    let store = Store::authenticate(credentials)?;
    let app: Product = receive_json(
        store.request(Method::GET, &store.product_url),
        "Reading the GiliGili Store product",
    )?;
    let published = app
        .last_published_application_submission
        .context("No published Store submission.")?;
    ensure!(
        app.id == PRODUCT_ID
            && template.get("Name") == Some(&app.package_identity_name)
            && template.get("Publisher") == Some(&app.publisher_name),
        "The Store product does not match the published GiliGili package."
    );
    let pending = app
        .pending_application_submission
        .as_ref()
        .map(|submission| submission.id.as_str());
    if submit {
        verify_resume_target(pending, resume.as_deref())?;
        return store.submit(
            &package,
            version.context("No verified Store package.")?,
            &published.id,
            pending,
        );
    }
    if let Some(id) = pending {
        let draft = store.submission(id)?;
        let status = draft["status"]
            .as_str()
            .filter(|s| s.bytes().all(|b| b.is_ascii_alphabetic()))
            .context("Invalid Store submission status.")?;
        println!("Pending Store submission {}: {status}. Last published: {}.", id, published.id);
        if status == "PendingCommit" {
            let previous = store.submission(&published.id)?;
            match verify_unchanged_draft(&previous, &draft) {
                Ok(()) => println!("The draft matches the published submission."),
                Err(error) => println!("Cannot resume this draft: {error}"),
            }
        }
    }
    println!("Authenticated to Microsoft Store product {PRODUCT_ID} and verified its identity.");
    Ok(())
}

fn verify_resume_target(pending: Option<&str>, expected: Option<&str>) -> Result<()> {
    ensure!(
        pending == expected,
        "The pending Store submission does not match the requested draft. Run check-store before retrying."
    );
    Ok(())
}

fn setting(name: &str) -> Result<String> {
    env::var(name)
        .ok()
        .filter(|value| !value.is_empty())
        .with_context(|| format!("Missing {name}."))
}

fn run_number(name: &str) -> Result<Option<NonZeroU64>> {
    let value = match env::var(name) {
        Ok(value) if !value.is_empty() => value,
        Ok(_) | Err(env::VarError::NotPresent) => return Ok(None),
        Err(_) => bail!("{name} must be a positive integer."),
    };
    ensure!(
        !value.starts_with('0') && value.bytes().all(|byte| byte.is_ascii_digit()),
        "{name} must be a positive integer."
    );
    Ok(Some(value.parse().with_context(|| format!("Invalid {name}."))?))
}

#[cfg(any(windows, test))]
pub(crate) fn package_manifest(version: &semver::Version) -> Result<String> {
    let version = MsixVersion::from_version(version)?;
    let document = Document::parse(MANIFEST_TEMPLATE)?;
    let range = document
        .root_element()
        .children()
        .find(|node| node.has_tag_name((APPX_NAMESPACE, "Identity")))
        .and_then(|node| node.attribute_node("Version"))
        .context("Missing MSIX version")?
        .range_value();
    let mut xml = MANIFEST_TEMPLATE.to_owned();
    xml.replace_range(range, &version.to_string());
    Ok(xml)
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct MsixVersion([u16; 4]);

impl MsixVersion {
    fn from_cargo_manifest(bytes: &[u8]) -> Result<Self> {
        #[derive(Deserialize)]
        struct Manifest {
            workspace: Workspace,
        }
        #[derive(Deserialize)]
        struct Workspace {
            package: Package,
        }
        #[derive(Deserialize)]
        struct Package {
            version: String,
        }

        let manifest: Manifest = toml::from_str(str::from_utf8(bytes)?)?;
        Self::from_version(&semver::Version::parse(&manifest.workspace.package.version)?)
    }

    fn from_version(version: &semver::Version) -> Result<Self> {
        let major = u16::try_from(version.major)?
            .checked_add(1)
            .context("MSIX major version overflow.")?;
        Ok(Self([major, version.minor.try_into()?, version.patch.try_into()?, 0]))
    }
}

impl fmt::Display for MsixVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [major, minor, build, revision] = self.0;
        write!(f, "{major}.{minor}.{build}.{revision}")
    }
}

impl FromStr for MsixVersion {
    type Err = anyhow::Error;

    fn from_str(value: &str) -> Result<Self> {
        let mut fields = value.split('.');
        let mut version = [0; 4];
        for component in &mut version {
            *component = fields.next().context("Incomplete Store package version.")?.parse()?;
        }
        ensure!(fields.next().is_none(), "Invalid Store package version.");
        Ok(Self(version))
    }
}

struct ManifestIdentity(BTreeMap<(Option<String>, String), String>);

impl ManifestIdentity {
    fn parse(xml: &str) -> Result<Self> {
        let document = Document::parse(xml).context("Invalid AppxManifest.xml.")?;
        let mut identities = document
            .root_element()
            .children()
            .filter(|node| node.has_tag_name((APPX_NAMESPACE, "Identity")));
        let identity = identities.next().context("Missing MSIX package identity.")?;
        ensure!(identities.next().is_none(), "Duplicate MSIX package identity.");
        Ok(Self(
            identity
                .attributes()
                .map(|attr| {
                    (
                        (attr.namespace().map(str::to_owned), attr.name().to_owned()),
                        attr.value().to_owned(),
                    )
                })
                .collect(),
        ))
    }

    fn get(&self, name: &str) -> Option<&str> {
        self.0.get(&(None, name.to_owned())).map(String::as_str)
    }

    fn verify_package(&self, package: &Path, version: MsixVersion) -> Result<()> {
        let mut archive = ZipArchive::new(File::open(package)?)?;
        ensure!(
            !archive.file_names_raw().any(|name| name == b"AppxSignature.p7x"),
            "The Store package should be unsigned."
        );
        let mut xml = String::new();
        archive.by_name(APPX_MANIFEST)?.read_to_string(&mut xml)?;
        let identity = Self::parse(&xml)?;
        let mut expected = self.0.clone();
        expected.insert((None, "Version".to_owned()), version.to_string());
        ensure!(
            identity.0 == expected,
            "MSIX identity, architecture, or version does not match the build."
        );
        Ok(())
    }
}

struct Credentials {
    tenant: String,
    client: String,
    secret: String,
}

impl Credentials {
    fn read() -> Result<Self> {
        Ok(Self {
            tenant: setting("AZURE_AD_TENANT_ID")?,
            client: setting("AZURE_AD_APPLICATION_CLIENT_ID")?,
            secret: setting("AZURE_AD_APPLICATION_SECRET")?,
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Product {
    id: String,
    package_identity_name: String,
    publisher_name: String,
    pending_application_submission: Option<Submission>,
    last_published_application_submission: Option<Submission>,
}

#[derive(Deserialize)]
struct Submission {
    id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PublishedSubmission {
    application_packages: Vec<ApplicationPackage>,
}

#[derive(Deserialize)]
struct ApplicationPackage {
    architecture: String,
    version: String,
}

impl ApplicationPackage {
    fn x64_version(&self) -> Result<Option<MsixVersion>> {
        self.architecture
            .eq_ignore_ascii_case(ARCHITECTURE)
            .then(|| self.version.parse())
            .transpose()
    }
}

struct Store {
    client: Client,
    token: String,
    product_url: String,
}

impl Store {
    fn authenticate(credentials: Credentials) -> Result<Self> {
        #[derive(Deserialize)]
        struct Token {
            access_token: String,
        }

        let client = Client::builder()
            .redirect(Policy::none())
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|_| anyhow::anyhow!("Could not initialize the Microsoft Store HTTP client."))?;
        let mut endpoint = Url::parse("https://login.microsoftonline.com")?;
        endpoint
            .path_segments_mut()
            .map_err(|()| anyhow::anyhow!("Invalid Microsoft Entra endpoint."))?
            .extend([&credentials.tenant, "oauth2", "token"]);
        let token: Token = receive_json(
            client.post(endpoint).form(&[
                ("grant_type", "client_credentials"),
                ("client_id", credentials.client.as_str()),
                ("client_secret", credentials.secret.as_str()),
                ("resource", STORE_API),
            ]),
            "Microsoft Entra authentication",
        )?;
        Ok(Self {
            client,
            token: token.access_token,
            product_url: format!("{STORE_API}/v1.0/my/applications/{PRODUCT_ID}"),
        })
    }

    fn request(&self, method: Method, url: &str) -> RequestBuilder {
        self.client.request(method, url).bearer_auth(&self.token)
    }

    fn empty_post(&self, url: &str) -> RequestBuilder {
        self.request(Method::POST, url).header(CONTENT_LENGTH, "0")
    }

    fn submission(&self, id: &str) -> Result<Value> {
        ensure_submission_id(id)?;
        let submission: Value = receive_json(
            self.request(Method::GET, &format!("{}/submissions/{id}", self.product_url)),
            "Reading a Store submission",
        )?;
        ensure!(submission["id"] == id, "Unexpected Store submission ID.");
        Ok(submission)
    }

    fn submit(
        &self,
        package: &Path,
        version: MsixVersion,
        published_id: &str,
        resume: Option<&str>,
    ) -> Result<()> {
        let submissions = format!("{}/submissions", self.product_url);
        let previous = self.submission(published_id)?;
        let published = PublishedSubmission::deserialize(&previous)
            .map_err(|_| anyhow::anyhow!("Invalid published Store submission."))?;
        let mut latest = None;
        for package in published.application_packages {
            latest = latest.max(package.x64_version()?);
        }
        ensure!(
            latest.is_some_and(|latest| version > latest),
            "The MSIX version must be newer than the published x64 Store package."
        );

        let bundle = package.with_extension("zip");
        let upload_name = format!("giligili-windows-{ARCHITECTURE}-{version}.msix");
        archive_package(package, &bundle, &upload_name)?;
        let mut draft: Value = if let Some(id) = resume {
            let draft = self.submission(id)?;
            verify_unchanged_draft(&previous, &draft)?;
            draft
        } else {
            receive_json(
                self.empty_post(&submissions).timeout(Duration::from_secs(180)),
                "Creating a Store submission",
            )?
        };
        let id = draft
            .get("id")
            .and_then(Value::as_str)
            .context("Missing draft submission ID.")?
            .to_owned();
        ensure_submission_id(&id)?;
        println!("Preparing Microsoft Store submission {id}.");
        let draft_url = format!("{submissions}/{id}");
        let upload_url = upload_url(&draft)?;
        update_packages(&mut draft, version, &upload_name)?;
        receive_json::<Value>(
            self.request(Method::PUT, &draft_url).json(&draft),
            &format!("Updating Store submission {id}"),
        )?;
        let file = File::open(bundle)?;
        let size = file.metadata()?.len();
        send(
            self.client
                .put(upload_url)
                .timeout(Duration::from_secs(180))
                .header("content-type", "application/zip")
                .header("x-ms-blob-type", "BlockBlob")
                .header("x-ms-version", "2021-12-02")
                .body(Body::sized(file, size)),
            &format!("Uploading the package for Store submission {id}"),
        )?;

        #[derive(Deserialize)]
        struct Commit {
            status: String,
        }

        let commit: Commit = receive_json(
            self.empty_post(&format!("{draft_url}/commit")),
            &format!("Committing Store submission {id}"),
        )?;
        ensure!(
            matches!(
                commit.status.as_str(),
                "CommitStarted"
                    | "PreProcessing"
                    | "Certification"
                    | "PendingPublication"
                    | "Publishing"
                    | "Published"
            ),
            "Store submission {id} did not enter certification. Check Partner Center."
        );
        println!("Microsoft Store accepted submission {id}. Status: {}.", commit.status);
        Ok(())
    }
}

fn verify_unchanged_draft(published: &Value, draft: &Value) -> Result<()> {
    ensure!(draft["status"] == "PendingCommit", "The submission is not a draft.");
    upload_url(draft)?;
    let published = published.as_object().context("Invalid published submission.")?;
    let draft = draft.as_object().context("Invalid draft.")?;
    for key in published.keys().chain(draft.keys()) {
        if matches!(
            key.as_str(),
            "id" | "status" | "statusDetails" | "fileUploadUrl" | "friendlyName"
        ) {
            continue;
        }
        if published.get(key) != draft.get(key) {
            ensure!(key.bytes().all(|b| b.is_ascii_alphabetic()), "Unexpected Store field.");
            bail!("Draft differs from the published submission in {key}.");
        }
    }
    Ok(())
}

fn update_packages(draft: &mut Value, version: MsixVersion, upload_name: &str) -> Result<()> {
    let packages = draft
        .get_mut("applicationPackages")
        .and_then(Value::as_array_mut)
        .context("Missing Store draft package list.")?;
    for item in packages.iter_mut() {
        let package = ApplicationPackage::deserialize(&*item)
            .map_err(|_| anyhow::anyhow!("Invalid package in the Store draft."))?;
        if let Some(previous) = package.x64_version()? {
            ensure!(
                version > previous,
                "The Store x64 package changed while preparing this submission."
            );
            item["fileStatus"] = json!("PendingDelete");
        }
    }
    packages.push(json!({
        "fileName": upload_name,
        "fileStatus": "PendingUpload",
        "minimumDirectXVersion": "None",
        "minimumSystemRam": "None",
    }));
    Ok(())
}

fn archive_package(package: &Path, bundle: &Path, upload_name: &str) -> Result<()> {
    let mut archive = ZipWriter::new(File::create_new(bundle)?);
    archive.start_file(
        upload_name,
        SimpleFileOptions::default().compression_method(CompressionMethod::Stored),
    )?;
    io::copy(&mut File::open(package)?, &mut archive)?;
    archive.finish()?;
    Ok(())
}

fn ensure_submission_id(id: &str) -> Result<()> {
    ensure!(
        !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit()),
        "The Store returned an invalid submission ID."
    );
    Ok(())
}

fn upload_url(draft: &Value) -> Result<Url> {
    let url = draft
        .get("fileUploadUrl")
        .and_then(Value::as_str)
        .and_then(|value| Url::parse(value).ok())
        .context("Missing or invalid Store upload URL.")?;
    ensure!(
        url.scheme() == "https"
            && url
                .host_str()
                .is_some_and(|host| host.ends_with(".blob.core.windows.net"))
            && url.username().is_empty()
            && url.password().is_none(),
        "The Store returned an unexpected upload host."
    );
    Ok(url)
}

fn receive_json<T: DeserializeOwned>(request: RequestBuilder, operation: &str) -> Result<T> {
    send(request, operation)?
        .json()
        .map_err(|_| anyhow::anyhow!("{operation} returned invalid JSON."))
}

fn send(request: RequestBuilder, operation: &str) -> Result<Response> {
    let response = request
        .send()
        .map_err(|_| anyhow::anyhow!("{operation} could not connect."))?;
    ensure!(
        response.status().is_success(),
        "{operation} failed with HTTP {}.",
        response.status().as_u16()
    );
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resume_requires_an_exact_pending_submission_id() {
        assert!(verify_resume_target(None, None).is_ok());
        assert!(verify_resume_target(Some("123"), Some("123")).is_ok());
        assert!(verify_resume_target(Some("123"), None).is_err());
        assert!(verify_resume_target(None, Some("123")).is_err());
        assert!(verify_resume_target(Some("123"), Some("124")).is_err());
    }

    #[test]
    fn store_draft_must_match_the_published_content() -> Result<()> {
        let published = json!({"id":"1","status":"Published","listings":{},"applicationPackages":[]});
        let mut draft = published.clone();
        draft["id"] = json!("2");
        draft["friendlyName"] = json!("Submission 2");
        draft["status"] = json!("PendingCommit");
        draft["fileUploadUrl"] = json!("https://example.blob.core.windows.net/upload");
        verify_unchanged_draft(&published, &draft)?;
        for (key, value) in [
            ("listings", json!({"en-us":{}})),
            ("status", json!("Certification")),
            ("applicationPackages", json!([{}])),
            ("pricing", json!({})),
        ] {
            let mut changed = draft.clone();
            changed[key] = value;
            assert!(verify_unchanged_draft(&published, &changed).is_err());
        }
        Ok(())
    }

    #[test]
    fn empty_store_post_sends_zero_content_length() -> Result<()> {
        use std::{
            io::{BufRead as _, BufReader, Write as _},
            net::{Ipv4Addr, TcpListener},
            thread,
        };

        let timeout = Duration::from_secs(5);
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let store = Store {
            client: Client::builder().no_proxy().timeout(timeout).build()?,
            token: "test-token".into(),
            product_url: format!("http://{}", listener.local_addr()?),
        };
        let server = thread::spawn(move || -> io::Result<Vec<String>> {
            let (mut stream, _) = listener.accept()?;
            stream.set_read_timeout(Some(timeout))?;
            let mut headers = Vec::new();
            for line in BufReader::new(&stream).lines() {
                let line = line?;
                if line.is_empty() {
                    break;
                }
                headers.push(line);
            }
            stream.write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")?;
            Ok(headers)
        });

        send(store.empty_post(&store.product_url), "Testing an empty Store POST")?;
        let headers = server.join().expect("HTTP test server panicked")?;
        assert_eq!(headers.first().map(String::as_str), Some("POST / HTTP/1.1"));
        assert!(
            headers
                .iter()
                .any(|line| line.eq_ignore_ascii_case("content-length: 0"))
        );
        Ok(())
    }

    #[test]
    fn store_version_comes_from_the_build_manifest() -> Result<()> {
        let manifest = br#"[workspace.package]
version = "0.12.3-rc.1+ci.4""#;
        assert_eq!(MsixVersion::from_cargo_manifest(manifest)?.to_string(), "1.12.3.0");
        assert!("1.12.3.0".parse::<MsixVersion>()? > "1.9.20.0".parse::<MsixVersion>()?);
        Ok(())
    }

    #[test]
    fn replaces_only_the_older_x64_package_in_the_draft() -> Result<()> {
        let arm = json!({"architecture": "arm64", "version": "2.0.0.0", "fileStatus": "Uploaded"});
        let mut draft = json!({
            "applicationPackages": [
                {"architecture": "X64", "version": "1.1.0.0", "fileStatus": "Uploaded", "fileName": "old.msix"},
                arm,
            ],
            "listings": {"en-us": {"title": "App"}},
        });
        let version = "1.2.0.0".parse()?;
        update_packages(&mut draft, version, "new.msix")?;
        assert_eq!(draft["applicationPackages"][0]["fileStatus"], "PendingDelete");
        assert_eq!(draft["applicationPackages"][0]["fileName"], "old.msix");
        assert_eq!(draft["applicationPackages"][1], arm);
        assert_eq!(draft["applicationPackages"][2]["fileName"], "new.msix");
        assert_eq!(draft["applicationPackages"][2]["fileStatus"], "PendingUpload");
        assert_eq!(draft["listings"]["en-us"]["title"], "App");
        Ok(())
    }

    #[test]
    fn a_newer_x64_package_in_the_draft_stops_the_submission() -> Result<()> {
        let mut draft = json!({
            "applicationPackages": [{"architecture": "x64", "version": "1.3.0.0"}],
        });
        assert!(update_packages(&mut draft, "1.2.0.0".parse()?, "new.msix").is_err());
        Ok(())
    }

    #[test]
    fn msix_must_match_the_built_version_and_store_identity() -> Result<()> {
        use std::io::Write as _;

        let staging = tempfile::tempdir()?;
        let template = ManifestIdentity::parse(MANIFEST_TEMPLATE)?;
        let xml = package_manifest(&"0.2.0".parse()?)?;
        let version = "1.2.0.0".parse()?;
        let package = |filename: &str, xml: &str, signed| -> Result<_> {
            let path = staging.path().join(filename);
            let mut archive = ZipWriter::new(File::create_new(&path)?);
            let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
            archive.start_file(APPX_MANIFEST, options)?;
            archive.write_all(xml.as_bytes())?;
            if signed {
                archive.start_file("AppxSignature.p7x", options)?;
            }
            archive.finish()?;
            Ok(path)
        };
        let matching = package("matching.msix", &xml, false)?;
        template.verify_package(&matching, version)?;
        assert!(template.verify_package(&matching, "1.3.0.0".parse()?).is_err());
        let wrong_identity = package("wrong.msix", &xml.replace("x64", "arm64"), false)?;
        assert!(template.verify_package(&wrong_identity, version).is_err());
        let signed = package("signed.msix", &xml, true)?;
        assert!(template.verify_package(&signed, version).is_err());
        Ok(())
    }

    #[test]
    fn package_version_matches_store_validation() -> Result<()> {
        let xml = package_manifest(&"0.2.3-beta.1".parse()?)?;
        let manifest = ManifestIdentity::parse(&xml)?;
        assert_eq!(manifest.get("Version"), Some("1.2.3.0"));
        assert_eq!(manifest.get("ProcessorArchitecture"), Some("x64"));
        assert!(package_manifest(&"65535.0.0".parse()?).is_err());
        Ok(())
    }
}
