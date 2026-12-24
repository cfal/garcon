use std::{
    ffi::{OsStr, OsString},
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

#[inline(always)]
pub fn reach_blocking_with<S: AsRef<OsStr>>(
    _site: &'static str,
    _scope: impl FnOnce() -> S,
) -> Reached {
    Reached::Proceed
}

#[inline(always)]
pub fn reach_with<S: AsRef<OsStr>>(
    _site: &'static str,
    _scope: impl FnOnce() -> S,
) -> Ready<Reached> {
    ready(Reached::Proceed)
}

pub struct Scope;

const _: () = assert!(std::mem::size_of::<Scope>() == 0);

impl Scope {
    #[inline(always)]
    pub fn new<S: Into<OsString>>(_scope: impl FnOnce() -> Option<S>) -> Self {
        Self
    }
}

#[inline(always)]
pub fn reach_blocking_scoped(_site: &'static str, _scope: &Scope) -> Reached {
    Reached::Proceed
}

#[inline(always)]
pub fn reach_scoped(_site: &'static str, _scope: &Scope) -> Ready<Reached> {
    ready(Reached::Proceed)
}
