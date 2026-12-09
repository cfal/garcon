//! The unkernel release the controller serves to Linux VM sessions.
//!
//! The browser bundles the matching `unkernel` SDK (`web/package.json`); the
//! kernel and distro images must come from the same release, since their ABI
//! changes between releases. The kernel is GPL-2.0, so Garcon fetches it from
//! the upstream release rather than redistributing it in its own bundle.

use garcon_contract::linux_vm::{LinuxVmAsset, LinuxVmDistro, LinuxVmDistroAsset, LinuxVmRelease};

pub(crate) const UNKERNEL_VERSION: &str = "0.3.0-261208-e33fa0c";
const RELEASE_URL: &str =
    "https://github.com/pithings/unkernel/releases/download/v0.3.0-261208-e33fa0c/";

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ReleaseAsset {
    pub file: &'static str,
    pub size: u64,
    pub sha256: &'static str,
    pub distro: Option<LinuxVmDistro>,
}

impl ReleaseAsset {
    pub(crate) fn url(&self) -> String {
        format!("{RELEASE_URL}{}", self.file)
    }
}

const KERNEL: ReleaseAsset = ReleaseAsset {
    file: "unkernel.wasm",
    size: 13_323_399,
    sha256: "d22b3b9da315ac1ac3f4553eb3df3b9f3387d5ca4d62182189722f44e3f1085e",
    distro: None,
};

const ASSETS: [ReleaseAsset; 3] = [
    KERNEL,
    ReleaseAsset {
        file: "alpine.erofs",
        size: 4_046_848,
        sha256: "dc82c43f120ba8e0ff9444dc80da489519c8e97fcd9c979b99630e12f297046a",
        distro: Some(LinuxVmDistro::Alpine),
    },
    ReleaseAsset {
        file: "debian.erofs",
        size: 77_791_232,
        sha256: "15c80aff5089bf6cbcd82964bcecafa1bea5086aa526170bcbd4974b947cdf78",
        distro: Some(LinuxVmDistro::Debian),
    },
];

pub(crate) fn release_asset(file: &str) -> Option<&'static ReleaseAsset> {
    ASSETS.iter().find(|asset| asset.file == file)
}

pub(crate) fn release() -> LinuxVmRelease {
    LinuxVmRelease {
        version: UNKERNEL_VERSION.to_owned(),
        kernel: LinuxVmAsset {
            file: KERNEL.file.to_owned(),
            size: KERNEL.size,
        },
        distros: ASSETS
            .iter()
            .filter_map(|asset| {
                Some(LinuxVmDistroAsset {
                    name: asset.distro?,
                    file: asset.file.to_owned(),
                    size: asset.size,
                })
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serves_the_release_of_the_bundled_sdk() {
        let manifest: serde_json::Value =
            garcon_js::json::from_str(include_str!("../../../../web/package.json")).unwrap();
        assert_eq!(manifest["dependencies"]["unkernel"], UNKERNEL_VERSION);
        assert!(RELEASE_URL.contains(&format!("/v{UNKERNEL_VERSION}/")));
    }

    #[test]
    fn names_only_release_files() {
        assert_eq!(release_asset("unkernel.wasm"), Some(&KERNEL));
        assert!(release_asset("../unkernel.wasm").is_none());
        assert_eq!(
            release()
                .distros
                .iter()
                .map(|distro| distro.file.as_str())
                .collect::<Vec<_>>(),
            ["alpine.erofs", "debian.erofs"]
        );
    }
}
