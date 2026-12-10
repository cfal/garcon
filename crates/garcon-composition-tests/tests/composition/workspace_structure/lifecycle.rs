//! Persistence, shutdown, and unwinding rules: atomic JSON writes, shutdown
//! ordering, and leases and guards that release on drop.

use std::collections::BTreeSet;
use std::path::PathBuf;

use syn::visit::Visit;

use super::syntax::Source;
use super::{compiled_only_for_tests, crate_sources};

#[test]
fn keeps_json_persistence_modules_on_the_shared_atomic_writer() {
    for path in [
        "garcon-stores/src/auth/store.rs",
        "garcon-chats/src/store.rs",
        "garcon-stores/src/settings/store.rs",
        "garcon-stores/src/shares/store.rs",
        "garcon-chats/src/metadata_store.rs",
        "garcon-stores/src/api_providers/store.rs",
        "garcon-stores/src/api_providers/assignments.rs",
    ] {
        let source = Source::at(path);
        let production = source.production();
        assert!(production.mentions("json_file_store"), "{path}");
        if path == "garcon-stores/src/shares/store.rs" {
            assert!(
                !production
                    .method_calls(None, "write_json_file_atomic")
                    .is_empty(),
                "{path}"
            );
        } else {
            assert!(production.mentions("AtomicJsonWriter"), "{path}");
            assert!(
                !production.method_calls(None, "write_json").is_empty(),
                "{path}"
            );
        }
        assert!(
            !production
                .called_paths()
                .iter()
                .any(|called| called == "fs::write" || called.ends_with("::fs::write")),
            "{path}"
        );
    }
}

#[test]
fn fences_agent_actions_synchronously_and_stops_handoff_recovery_before_shutdown_drains_dependencies()
 {
    let server = Source::at("garcon-controller/src/server.rs");
    let shutdown = server.function("shutdown");
    let fenced = shutdown.position("self.shutting_down.set(true)");
    let first_await = shutdown.awaits().into_iter().min().unwrap();
    assert!(fenced < first_await);

    let cleanup = Source::at("garcon-controller/src/server/cleanup.rs");
    let quiesced = cleanup.binding("quiesced");
    let [abort] = quiesced.method_calls(None, "abort_for_shutdown")[..] else {
        panic!("the quiesced block aborts execution exactly once");
    };
    assert!(quiesced.position("StartedChatSurface::quiesce_execution") < abort);
    // The abort phase is the first suspension and precedes every drain.
    assert!(quiesced.awaits().iter().all(|position| abort < *position));
    assert!(abort < quiesced.macro_position("drain", "browser socket drain"));

    let surface = Source::at("garcon-controller/src/chat_surface/startup.rs");
    let quiesce = surface.function("quiesce_execution");
    let actions = quiesce.position("self.agent_commands.shutdown()");
    let queue = quiesce.method_calls(Some("coordinator"), "begin_shutdown")[0];
    let handoffs = quiesce.method_calls(Some("handoffs"), "shutdown")[0];
    assert!(actions < queue && queue < handoffs);
}

/// Lease and guard types released by something other than their own `Drop`,
/// by crate directory and type name.
const RELEASED_WITHOUT_DROP: [(&str, &str); 5] = [
    // Its MutexGuard and TaskTrackerToken fields release on drop.
    ("garcon-base", "WriteGuard"),
    // Its WriteGuard field releases on drop.
    ("garcon-stores", "CatalogRevisionLease"),
    // Its CatalogRevisionLease field releases on drop.
    ("garcon-controller", "BoardLease"),
    // Its WorkspaceLease fields release on drop.
    ("garcon-controller", "ControllerLease"),
    // Core closes it explicitly; its documentation says why it has no Drop.
    ("garcon-ledger", "ProducerLease"),
];

/// A lease or guard that releases nothing when a panic unwinds past it leaks
/// what it holds, so each type with such a name implements `Drop`. Types are
/// read from the workspace's `src` trees, outside `#[cfg(test)]` modules, and
/// keyed by crate as well as name, since a `Drop` impl lives in its type's crate.
#[test]
fn lease_and_guard_types_release_on_drop() {
    type Key = (String, String);

    #[derive(Default)]
    struct Types {
        krate: String,
        file: PathBuf,
        declared: Vec<(Key, PathBuf)>,
        dropped: BTreeSet<Key>,
    }

    impl Types {
        fn declare(&mut self, ident: &syn::Ident) {
            let name = ident.to_string();
            if name.ends_with("Lease") || name.ends_with("Guard") {
                self.declared
                    .push(((self.krate.clone(), name), self.file.clone()));
            }
        }
    }

    impl<'ast> Visit<'ast> for Types {
        fn visit_item_mod(&mut self, module: &'ast syn::ItemMod) {
            if !module.attrs.iter().any(compiled_only_for_tests) {
                syn::visit::visit_item_mod(self, module);
            }
        }

        fn visit_item_struct(&mut self, item: &'ast syn::ItemStruct) {
            if !item.attrs.iter().any(compiled_only_for_tests) {
                self.declare(&item.ident);
            }
        }

        fn visit_item_enum(&mut self, item: &'ast syn::ItemEnum) {
            if !item.attrs.iter().any(compiled_only_for_tests) {
                self.declare(&item.ident);
            }
        }

        fn visit_item_impl(&mut self, item: &'ast syn::ItemImpl) {
            if item.attrs.iter().any(compiled_only_for_tests) {
                return;
            }
            if let Some((_, trait_path, _)) = &item.trait_
                && trait_path
                    .segments
                    .last()
                    .is_some_and(|segment| segment.ident == "Drop")
                && let syn::Type::Path(self_type) = &*item.self_ty
                && let Some(segment) = self_type.path.segments.last()
            {
                self.dropped
                    .insert((self.krate.clone(), segment.ident.to_string()));
            }
            syn::visit::visit_item_impl(self, item);
        }
    }

    fn key((krate, name): &Key) -> (&str, &str) {
        (krate, name)
    }

    let mut types = Types::default();
    for (krate, path) in crate_sources() {
        let source = std::fs::read_to_string(&path).unwrap();
        let ast =
            syn::parse_file(&source).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        types.krate = krate;
        types.file = path;
        types.visit_file(&ast);
    }

    let dropped: BTreeSet<_> = types.dropped.iter().map(key).collect();
    let allowed: BTreeSet<_> = RELEASED_WITHOUT_DROP.into_iter().collect();
    let leaking: Vec<_> = types
        .declared
        .iter()
        .filter(|(declared, _)| {
            !dropped.contains(&key(declared)) && !allowed.contains(&key(declared))
        })
        .map(|((krate, name), path)| format!("{krate} {name} in {}", path.display()))
        .collect();
    assert!(
        leaking.is_empty(),
        "these types release nothing on drop: {leaking:?}"
    );
    for (krate, name) in allowed {
        assert!(
            types
                .declared
                .iter()
                .any(|(declared, _)| key(declared) == (krate, name)),
            "{krate} {name} is listed but no longer declared; remove it"
        );
        assert!(
            !dropped.contains(&(krate, name)),
            "{krate} {name} now implements Drop; remove it from the list"
        );
    }
}

/// A guard that asks `std::thread::panicking()` does not run when a contained
/// future is dropped, which happens after `catch_unwind` has returned, nor when
/// its task is simply dropped.
#[test]
fn production_code_does_not_ask_whether_the_thread_is_panicking() {
    #[derive(Default)]
    struct Panicking {
        asks: usize,
    }

    impl Panicking {
        fn check_macro_tokens(&mut self, mut tokens: syn::buffer::Cursor<'_>) {
            let mut after_thread = false;
            while !tokens.eof() {
                if let Some((inner, _, _, next)) = tokens.any_group() {
                    self.check_macro_tokens(inner);
                    after_thread = false;
                    tokens = next;
                } else if let Some((ident, next)) = tokens.ident() {
                    self.asks += usize::from(after_thread && ident == "panicking");
                    after_thread = ident == "thread";
                    tokens = next;
                } else {
                    tokens = tokens.token_tree().unwrap().1;
                }
            }
        }
    }

    impl<'ast> Visit<'ast> for Panicking {
        fn visit_item_mod(&mut self, module: &'ast syn::ItemMod) {
            if !module.attrs.iter().any(compiled_only_for_tests) {
                syn::visit::visit_item_mod(self, module);
            }
        }

        fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
            let test_only = item
                .attrs
                .iter()
                .any(|attr| attr.path().is_ident("test") || compiled_only_for_tests(attr));
            if !test_only {
                syn::visit::visit_item_fn(self, item);
            }
        }

        fn visit_item_impl(&mut self, item: &'ast syn::ItemImpl) {
            if !item.attrs.iter().any(compiled_only_for_tests) {
                syn::visit::visit_item_impl(self, item);
            }
        }

        fn visit_path(&mut self, path: &'ast syn::Path) {
            let mut names = path.segments.iter().rev().map(|segment| &segment.ident);
            let asks = names.next().is_some_and(|name| name == "panicking")
                && names.next().is_some_and(|name| name == "thread");
            self.asks += usize::from(asks);
            syn::visit::visit_path(self, path);
        }

        fn visit_use_name(&mut self, name: &'ast syn::UseName) {
            self.asks += usize::from(name.ident == "panicking");
        }

        fn visit_use_rename(&mut self, rename: &'ast syn::UseRename) {
            self.asks += usize::from(rename.ident == "panicking");
        }

        fn visit_macro(&mut self, item: &'ast syn::Macro) {
            self.check_macro_tokens(syn::buffer::TokenBuffer::new2(item.tokens.clone()).begin());
        }
    }

    let asking: Vec<_> = crate_sources()
        .into_iter()
        .filter(|(_, path)| {
            let source = std::fs::read_to_string(path).unwrap();
            let ast = syn::parse_file(&source)
                .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
            let mut panicking = Panicking::default();
            panicking.visit_file(&ast);
            panicking.asks > 0
        })
        .map(|(_, path)| path.display().to_string())
        .collect();
    assert!(
        asking.is_empty(),
        "these files ask std::thread::panicking(), which is false when a contained \
         future is dropped and for a plain drop; disarm the guard when its work \
         completes instead: {asking:?}"
    );
}
