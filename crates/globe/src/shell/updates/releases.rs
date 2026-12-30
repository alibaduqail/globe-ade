use semver::Version;
use serde::Deserialize;

pub(super) const REPOSITORY: &str = "alibaduqail/globe-ade";
pub(super) const DOWNLOAD_LIMIT: u64 = 512 << 20;
const NO_RELEASE: &str = "No stable Globe release was found among the latest 100 releases.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Platform {
    AppleSilicon,
    IntelMac,
    LinuxArm,
    LinuxIntel,
    Unsupported,
}

impl Platform {
    pub(super) fn current() -> Self {
        match (std::env::consts::OS, std::env::consts::ARCH) {
            ("macos", "aarch64") => Self::AppleSilicon,
            ("macos", "x86_64") => Self::IntelMac,
            ("linux", "aarch64") => Self::LinuxArm,
            ("linux", "x86_64") => Self::LinuxIntel,
            _ => Self::Unsupported,
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::AppleSilicon => "macOS · Apple silicon",
            Self::IntelMac => "macOS · Intel",
            Self::LinuxArm => "Linux · ARM64",
            Self::LinuxIntel => "Linux · x86-64",
            Self::Unsupported => "Unsupported platform",
        }
    }

    fn filename(self, version: &Version) -> Option<String> {
        let suffix = match self {
            Self::AppleSilicon => "macos-arm64.zip",
            Self::IntelMac => "macos-x86_64.zip",
            Self::LinuxArm => "linux-aarch64.tar.xz",
            Self::LinuxIntel => "linux-x86_64.tar.xz",
            Self::Unsupported => return None,
        };
        Some(format!("globe-{version}-{suffix}"))
    }
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    id: u64,
    name: String,
    state: String,
    size: u64,
    digest: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Archive {
    pub id: u64,
    pub name: String,
    pub size: u64,
    pub digest: [u8; 32],
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Check {
    Current(Version),
    New {
        version: Version,
        archive: Result<Archive, &'static str>,
    },
}

pub(super) fn check(data: &[u8], current: &str, platform: Platform) -> Result<Check, String> {
    let current = Version::parse(current).map_err(|_| "Globe could not read its own version.")?;
    let rows: Vec<Release> = serde_json::from_slice(data)
        .map_err(|_| "GitHub returned an unreadable release list. Try again later.")?;
    let (version, release) = rows
        .into_iter()
        .filter(|row| !row.draft && !row.prerelease)
        .filter_map(|row| {
            let version = Version::parse(row.tag_name.strip_prefix("v")?).ok()?;
            version.pre.is_empty().then_some((version, row))
        })
        .max_by(|(a, _), (b, _)| a.cmp_precedence(b))
        .ok_or(NO_RELEASE)?;
    if !version.cmp_precedence(&current).is_gt() {
        return Ok(Check::Current(version));
    }
    let archive = select(&version, release.assets, platform);
    Ok(Check::New { version, archive })
}

fn select(
    version: &Version,
    assets: Vec<Asset>,
    platform: Platform,
) -> Result<Archive, &'static str> {
    let name = platform
        .filename(version)
        .ok_or("No downloads are supported for this platform.")?;
    let mut candidates = assets
        .into_iter()
        .filter(|asset| asset.name == name && asset.state == "uploaded");
    let asset = candidates
        .next()
        .ok_or("This release has no archive for your platform.")?;
    if candidates.next().is_some() || asset.id == 0 || !(1..=DOWNLOAD_LIMIT).contains(&asset.size) {
        return Err("GitHub returned inconsistent archive information.");
    }
    let invalid = "This archive has no valid SHA-256 digest on GitHub. Download is disabled.";
    let hex = asset
        .digest
        .as_deref()
        .and_then(|s| s.strip_prefix("sha256:"))
        .filter(|hex| hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or(invalid)?;
    let mut digest = [0; 32];
    for (slot, byte) in digest.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[slot * 2..slot * 2 + 2], 16).map_err(|_| invalid)?;
    }
    Ok(Archive {
        id: asset.id,
        name,
        size: asset.size,
        digest,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_the_newest_stable_globe_release_by_version_instead_of_publish_order() {
        let releases = br#"[
            {"tag_name":"v0.9.9","draft":false,"prerelease":false,"assets":[]},
            {"tag_name":"v0.20.0-beta.1","draft":false,"prerelease":false,"assets":[]},
            {"tag_name":"v1.0.0","draft":true,"prerelease":false,"assets":[]},
            {"tag_name":"v0.10.1","draft":false,"prerelease":false,"assets":[]},
            {"tag_name":"other-v2.0.0","draft":false,"prerelease":false,"assets":[]},
            {"tag_name":"v1.2.3","draft":false,"prerelease":true,"assets":[]}
        ]"#;
        let latest = check(releases, "0.9.9", Platform::AppleSilicon).expect("release list");
        let Check::New { version, archive } = latest else {
            panic!("newer release expected")
        };
        assert_eq!(version, Version::new(0, 10, 1));
        assert!(archive.is_err());
        assert_eq!(
            check(releases, "0.10.1+local.4", Platform::AppleSilicon),
            Ok(Check::Current(version))
        );
    }

    #[test]
    fn only_the_exact_uploaded_archive_with_a_published_digest_is_downloadable() {
        let response = |digest: Option<&str>| {
            serde_json::json!([{
            "tag_name":"v0.4.0", "draft":false, "prerelease":false, "assets":[
                { "id":1,"name":"globe-0.4.0-macos-x86_64.zip","size":10,"state":"uploaded","digest":digest },
                { "id":2,"name":"../globe-0.4.0-macos-arm64.zip","size":10,"state":"uploaded","digest":digest },
                { "id":3,"name":"globe-0.4.0-macos-arm64.zip","size":10,"state":"uploaded","digest":digest },
                { "id":4,"name":"globe-0.4.0-linux-aarch64.tar.xz","size":10,"state":"starter","digest":digest }
            ]
        }]).to_string()
        };
        let selected = |platform, digest| {
            let status = check(response(digest).as_bytes(), "0.3.0", platform).expect("version");
            let Check::New { archive, .. } = status else {
                panic!("update expected")
            };
            archive.map(|a| a.id)
        };
        let digest =
            Some("sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(selected(Platform::AppleSilicon, digest), Ok(3));
        assert_eq!(selected(Platform::IntelMac, digest), Ok(1));
        assert!(selected(Platform::LinuxArm, digest).is_err());
        assert!(selected(Platform::AppleSilicon, None).is_err());
        assert!(selected(Platform::AppleSilicon, Some("sha256:bad")).is_err());
    }
}
