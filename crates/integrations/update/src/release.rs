//! Releases on GitHub: which one is the latest, and its files.

use crate::UpdateError;
use semver::Version;
use serde::Deserialize;

const LATEST: &str = "https://api.github.com/repos/duckify-dev/duckify/releases/latest";
const RELEASES: &str = "https://github.com/duckify-dev/duckify/releases";
const MAX_ANSWER: usize = 2 * 1024 * 1024;
const MAX_MANIFEST: usize = 64 * 1024;
pub(crate) const MAX_PACKAGE: usize = 300 * 1024 * 1024;

/// What a release has for one kind of computer. The names must not change: installed
/// versions look for them in every newer release.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Package {
    /// End of the file's name.
    end: &'static str,
    /// Hashes of the packages. Its signature is next to it, with `.sig` added.
    manifest: &'static str,
    /// Built and added to the release on its own, so that it never holds up the others.
    later: bool,
}

const MACOS: Package = Package {
    end: "macos.dmg",
    manifest: "SHASUMS256.txt",
    later: false,
};
const WINDOWS_X64: Package = Package {
    end: "windows-x64.zip",
    manifest: "SHASUMS256.txt",
    later: false,
};
const WINDOWS_ARM64: Package = Package {
    end: "windows-arm64.zip",
    manifest: "SHASUMS256-windows-arm64.txt",
    later: true,
};
const LINUX_X64: Package = Package {
    end: "linux-x64.AppImage",
    manifest: "SHASUMS256-linux-x64.txt",
    later: true,
};
const LINUX_ARM64: Package = Package {
    end: "linux-arm64.AppImage",
    manifest: "SHASUMS256-linux-arm64.txt",
    later: true,
};

#[cfg(target_os = "linux")]
const DEB: Package = Package {
    end: if cfg!(target_arch = "aarch64") {
        "linux-arm64.deb"
    } else {
        "linux-x64.deb"
    },
    ..PACKAGE
};

/// The same kind as this build. The x64 build stays x64 also on Windows on ARM, where it
/// runs through emulation, for as long as the ARM64 one is an alpha.
const PACKAGE: Package = if cfg!(all(windows, target_arch = "aarch64")) {
    WINDOWS_ARM64
} else if cfg!(windows) {
    WINDOWS_X64
} else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
    LINUX_ARM64
} else if cfg!(target_os = "linux") {
    LINUX_X64
} else {
    MACOS
};

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Release {
    pub version: Version,
    tag: String,
    files: Vec<String>,
    /// Address that the page and the files are under.
    base: String,
    package: Package,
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
    let release = Release::from_answer(answer, base)?;
    #[cfg(target_os = "linux")]
    if crate::deb::program().is_some() {
        return Ok(Release {
            package: DEB,
            ..release
        });
    }
    Ok(release)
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
            package: PACKAGE,
        })
    }

    /// The `.deb` of a version, known only by its tag.
    #[cfg(target_os = "linux")]
    pub fn deb(tag: &str) -> Result<Self, UpdateError> {
        let answer = Answer {
            tag_name: tag.to_owned(),
            assets: Vec::new(),
        };
        Ok(Self {
            package: DEB,
            ..Self::from_answer(answer, RELEASES)?
        })
    }

    #[cfg(target_os = "linux")]
    pub fn tag(&self) -> &str {
        &self.tag
    }

    pub fn newer_than(&self, current: &str) -> Result<bool, UpdateError> {
        Ok(self.version > version(current)?)
    }

    pub fn page(&self) -> String {
        format!("{}/tag/{}", self.base, self.tag)
    }

    /// The name carries the version, so a signed manifest is good for one release only.
    pub fn package_name(&self) -> String {
        self.name_of(self.package)
    }

    fn name_of(&self, package: Package) -> String {
        format!("Duckify-{}-{}", self.tag, package.end)
    }

    /// Has everything that is needed to verify and install it.
    pub fn installable(&self) -> bool {
        self.has_all(self.package)
    }

    fn has_all(&self, package: Package) -> bool {
        let names = [
            self.name_of(package),
            package.manifest.to_owned(),
            format!("{}.sig", package.manifest),
        ];
        names.iter().all(|n| self.files.contains(n))
    }

    /// Some packages come later than the others, or not at all if their build failed.
    /// Until then there is nothing to tell a user who has that one.
    pub fn still_without_package(&self) -> bool {
        self.package.later && !self.files.contains(&self.package_name())
    }

    pub async fn manifest(&self, client: &reqwest::Client) -> Result<Vec<u8>, UpdateError> {
        self.file(client, self.package.manifest, MAX_MANIFEST, |_| ())
            .await
    }

    pub async fn signature(&self, client: &reqwest::Client) -> Result<Vec<u8>, UpdateError> {
        let name = format!("{}.sig", self.package.manifest);
        self.file(client, &name, MAX_MANIFEST, |_| ()).await
    }

    /// `progress` gets 0..=100.
    pub async fn package(
        &self,
        client: &reqwest::Client,
        progress: impl Fn(u8),
    ) -> Result<Vec<u8>, UpdateError> {
        self.file(client, &self.package_name(), MAX_PACKAGE, progress)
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
            package: PACKAGE,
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
        for (package, name, manifest) in [
            (MACOS, "Duckify-v1.2.3-macos.dmg", "SHASUMS256.txt"),
            (
                WINDOWS_X64,
                "Duckify-v1.2.3-windows-x64.zip",
                "SHASUMS256.txt",
            ),
            (
                WINDOWS_ARM64,
                "Duckify-v1.2.3-windows-arm64.zip",
                "SHASUMS256-windows-arm64.txt",
            ),
            (
                LINUX_X64,
                "Duckify-v1.2.3-linux-x64.AppImage",
                "SHASUMS256-linux-x64.txt",
            ),
            (
                LINUX_ARM64,
                "Duckify-v1.2.3-linux-arm64.AppImage",
                "SHASUMS256-linux-arm64.txt",
            ),
        ] {
            let mut r = Release::for_test("v1.2.3", &[name, manifest]);
            assert!(!r.has_all(package));
            r.files.push(format!("{manifest}.sig"));
            assert!(r.has_all(package));
        }
    }
}
