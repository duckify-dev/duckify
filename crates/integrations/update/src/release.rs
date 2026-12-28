//! Releases on GitHub: which one is the latest, and its files.

use crate::UpdateError;
use semver::Version;
use serde::Deserialize;

const LATEST: &str = "https://api.github.com/repos/nikola04/duckify/releases/latest";
const RELEASES: &str = "https://github.com/nikola04/duckify/releases";
const MAX_ANSWER: usize = 2 * 1024 * 1024;
const MAX_MANIFEST: usize = 64 * 1024;
const MAX_PACKAGE: usize = 300 * 1024 * 1024;

/// What a release has for one kind of computer. The names must not change: installed
/// versions look for them in every newer release.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Package {
    /// End of the file's name.
    end: &'static str,
    /// Hashes of the packages. Its signature is next to it, with `.sig` added.
    manifest: &'static str,
}

#[cfg(any(not(windows), test))]
const MACOS: Package = Package {
    end: "macos.dmg",
    manifest: "SHASUMS256.txt",
};
#[cfg(any(windows, test))]
const WINDOWS_X64: Package = Package {
    end: "windows-x64.zip",
    manifest: "SHASUMS256.txt",
};
/// Built and added to the release on its own, so that it never holds up the others.
const WINDOWS_ARM64: Package = Package {
    end: "windows-arm64.zip",
    manifest: "SHASUMS256-windows-arm64.txt",
};

/// The packages that this computer can use, the best one first.
fn usable() -> &'static [Package] {
    #[cfg(windows)]
    return for_windows(cfg!(target_arch = "aarch64"), crate::machine::is_arm64());
    #[cfg(not(windows))]
    &[MACOS]
}

/// Windows on ARM also runs x64 programs, but slower. Whoever has that one moves to the
/// native one; nobody moves back.
#[cfg(any(windows, test))]
fn for_windows(arm64_build: bool, arm64_machine: bool) -> &'static [Package] {
    match (arm64_build, arm64_machine) {
        (true, _) => &[WINDOWS_ARM64],
        (false, true) => &[WINDOWS_ARM64, WINDOWS_X64],
        (false, false) => &[WINDOWS_X64],
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Release {
    pub version: Version,
    tag: String,
    files: Vec<String>,
    /// Address that the page and the files are under.
    base: String,
}

#[derive(Deserialize)]
struct Answer {
    tag_name: String,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
}

/// `source`: see `UpdateConfig::source`.
pub(crate) async fn latest(
    client: &reqwest::Client,
    source: Option<&str>,
) -> Result<Release, UpdateError> {
    let (latest, base) = match source {
        Some(s) => (format!("{s}/latest.json"), s),
        None => (LATEST.to_owned(), RELEASES),
    };
    let request = client
        .get(latest)
        .header("Accept", "application/vnd.github+json");
    let bytes = read(request, MAX_ANSWER, |_| ()).await?;
    let answer = serde_json::from_slice(&bytes).map_err(|e| UpdateError::Answer(e.to_string()))?;
    Release::from_answer(answer, base)
}

fn version(s: &str) -> Result<Version, UpdateError> {
    Version::parse(s).map_err(|e| UpdateError::Answer(format!("version {s:?}: {e}")))
}

impl Release {
    fn from_answer(answer: Answer, base: &str) -> Result<Self, UpdateError> {
        let tag = answer.tag_name;
        Ok(Self {
            version: version(tag.strip_prefix('v').unwrap_or(&tag))?,
            files: answer.assets.into_iter().map(|a| a.name).collect(),
            tag,
            base: base.to_owned(),
        })
    }

    pub fn newer_than(&self, current: &str) -> Result<bool, UpdateError> {
        Ok(self.version > version(current)?)
    }

    pub fn page(&self) -> String {
        format!("{}/tag/{}", self.base, self.tag)
    }

    /// The name carries the version, so a signed manifest is good for one release only.
    pub fn file_name(&self, package: Package) -> String {
        format!("Duckify-{}-{}", self.tag, package.end)
    }

    /// The package to install, with everything that is needed to verify it.
    pub fn package(&self) -> Option<Package> {
        self.best_of(usable())
    }

    fn best_of(&self, packages: &[Package]) -> Option<Package> {
        packages.iter().copied().find(|p| {
            [
                self.file_name(*p),
                p.manifest.to_owned(),
                format!("{}.sig", p.manifest),
            ]
            .iter()
            .all(|n| self.files.contains(n))
        })
    }

    /// The package for Windows on ARM comes later than the others, or not at all if its
    /// build failed. Until then there is nothing to tell a user who has that one.
    pub fn still_without_package(&self) -> bool {
        self.lacks_arm64(usable())
    }

    fn lacks_arm64(&self, packages: &[Package]) -> bool {
        packages == [WINDOWS_ARM64] && !self.files.contains(&self.file_name(WINDOWS_ARM64))
    }

    pub async fn manifest(
        &self,
        client: &reqwest::Client,
        package: Package,
    ) -> Result<Vec<u8>, UpdateError> {
        self.file(client, package.manifest, MAX_MANIFEST, |_| ())
            .await
    }

    pub async fn signature(
        &self,
        client: &reqwest::Client,
        package: Package,
    ) -> Result<Vec<u8>, UpdateError> {
        let name = format!("{}.sig", package.manifest);
        self.file(client, &name, MAX_MANIFEST, |_| ()).await
    }

    /// `progress` gets 0..=100.
    pub async fn download(
        &self,
        client: &reqwest::Client,
        package: Package,
        progress: impl Fn(u8),
    ) -> Result<Vec<u8>, UpdateError> {
        self.file(client, &self.file_name(package), MAX_PACKAGE, progress)
            .await
    }

    async fn file(
        &self,
        client: &reqwest::Client,
        name: &str,
        max: usize,
        progress: impl Fn(u8),
    ) -> Result<Vec<u8>, UpdateError> {
        let url = format!("{}/download/{}/{name}", self.base, self.tag);
        read(client.get(url), max, progress).await
    }

    #[cfg(test)]
    pub fn for_test(tag: &str, files: &[&str]) -> Self {
        Self {
            version: version(&tag[1..]).unwrap(),
            tag: tag.into(),
            files: files.iter().map(|f| f.to_string()).collect(),
            base: RELEASES.into(),
        }
    }
}

async fn read(
    request: reqwest::RequestBuilder,
    max: usize,
    progress: impl Fn(u8),
) -> Result<Vec<u8>, UpdateError> {
    let mut response = request.send().await?.error_for_status()?;
    let length = response.content_length();
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if bytes.len() + chunk.len() > max {
            return Err(UpdateError::TooLarge);
        }
        bytes.extend_from_slice(&chunk);
        if let Some(length) = length.filter(|l| *l > 0) {
            progress((bytes.len() as u64 * 100 / length).min(100) as u8);
        }
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_answer_of_github() {
        let json = r#"{"tag_name":"v0.5.10","prerelease":false,"assets":[{"name":"a","size":1}]}"#;
        let r = Release::from_answer(serde_json::from_str(json).unwrap(), RELEASES).unwrap();
        assert_eq!(r, Release::for_test("v0.5.10", &["a"]));
        assert!(r.newer_than("0.5.9").unwrap(), "compared as numbers");
        assert!(!r.newer_than("0.5.10").unwrap());
        assert!(!r.newer_than("0.6.0").unwrap(), "never goes back");
        assert!(r.newer_than("0.5.10-beta").unwrap());
        assert!(r.page().ends_with("/releases/tag/v0.5.10"));
        let bad = r#"{"tag_name":"../../other"}"#;
        assert!(Release::from_answer(serde_json::from_str(bad).unwrap(), RELEASES).is_err());
    }

    #[test]
    fn needs_the_signature_to_be_installable() {
        let mut r = Release::for_test("v1.2.3", &["Duckify-v1.2.3-macos.dmg", "SHASUMS256.txt"]);
        assert_eq!(r.best_of(&[MACOS]), None);
        r.files.push("SHASUMS256.txt.sig".into());
        assert_eq!(r.best_of(&[MACOS]), Some(MACOS));
    }

    #[test]
    fn picks_the_package_for_the_computer() {
        let x64 = [
            "Duckify-v1.2.3-windows-x64.zip",
            "SHASUMS256.txt",
            "SHASUMS256.txt.sig",
        ];
        let arm64 = [
            "Duckify-v1.2.3-windows-arm64.zip",
            "SHASUMS256-windows-arm64.txt",
            "SHASUMS256-windows-arm64.txt.sig",
        ];
        let first = Release::for_test("v1.2.3", &x64);
        let full = Release::for_test("v1.2.3", &[x64, arm64].concat());
        let pick = |r: &Release, build, machine| r.best_of(for_windows(build, machine));

        assert_eq!(pick(&full, false, false), Some(WINDOWS_X64));
        assert_eq!(pick(&full, false, true), Some(WINDOWS_ARM64));
        assert_eq!(pick(&full, true, true), Some(WINDOWS_ARM64));

        // The ARM64 package is not there yet.
        assert_eq!(pick(&first, false, true), Some(WINDOWS_X64));
        assert_eq!(pick(&first, true, true), None);
        assert!(first.lacks_arm64(for_windows(true, true)));
        assert!(!first.lacks_arm64(for_windows(false, true)));
        assert!(!full.lacks_arm64(for_windows(true, true)));
    }
}
