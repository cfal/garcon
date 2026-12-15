mod arguments;
pub mod child_test;
mod compare;
mod corpus;
#[cfg(unix)]
pub mod fixtures;
mod ledger;
pub mod markers;
mod replay;
#[cfg(unix)]
pub mod shutdown_process;

pub use arguments::{bigint, javascript_number, round_tripped, text, unknown};
pub use corpus::read_case_text;
pub use replay::{CaseError, Stats, replay, replay_with_expected_wildcards};

pub fn evaluation_host() -> std::path::PathBuf {
    let exe = std::env::current_exe().expect("libtest executable");
    let profile = exe
        .parent()
        .filter(|dir| dir.ends_with("deps"))
        .and_then(std::path::Path::parent)
        .expect("libtest executable under profile/deps");
    profile.join("examples").join(format!(
        "garcon-eval-test-host{}",
        std::env::consts::EXE_SUFFIX
    ))
}
