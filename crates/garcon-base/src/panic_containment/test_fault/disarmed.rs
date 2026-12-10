use std::{
    ffi::OsStr,
    future::{Ready, ready},
};

use tokio_util::sync::CancellationToken;

use super::Reached;

#[inline(always)]
pub fn maybe_panic(_site: &'static str) {}

#[inline(always)]
pub fn reach_blocking(_site: &'static str, _scope: &(impl AsRef<OsStr> + ?Sized)) -> Reached {
    Reached::Proceed
}

#[inline(always)]
pub fn reach(_site: &'static str, _scope: &(impl AsRef<OsStr> + ?Sized)) -> Ready<Reached> {
    ready(Reached::Proceed)
}

#[inline(always)]
pub fn reach_cancellable(
    _site: &'static str,
    _scope: &(impl AsRef<OsStr> + ?Sized),
    _cancel: &CancellationToken,
) -> Ready<Option<Reached>> {
    ready(Some(Reached::Proceed))
}
