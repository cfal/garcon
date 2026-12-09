//! Linux VM session DTOs, mirrored by `contract/linux-vm.ts`.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LinuxVmDistro {
    Alpine,
    Debian,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinuxVmAsset {
    pub file: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinuxVmDistroAsset {
    pub name: LinuxVmDistro,
    pub file: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinuxVmRelease {
    pub version: String,
    pub kernel: LinuxVmAsset,
    pub distros: Vec<LinuxVmDistroAsset>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinuxVmSession {
    pub session_id: String,
    pub executor_id: String,
    pub assets_path: String,
    pub network_path: String,
    pub release: LinuxVmRelease,
}
