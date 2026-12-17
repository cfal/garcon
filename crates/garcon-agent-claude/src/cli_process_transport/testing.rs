use super::{ClaudeProcessOptions, ClaudeSubprocess, Rc, RefCell, defer, io};

type SpawnOverride = dyn Fn(&ClaudeProcessOptions) -> io::Result<ClaudeSubprocess>;

thread_local! {
    static SPAWNS: RefCell<Vec<Rc<SpawnOverride>>> = const { RefCell::new(Vec::new()) };
}

pub(super) fn current_spawn() -> Option<Rc<SpawnOverride>> {
    SPAWNS.with_borrow(|spawns| spawns.last().cloned())
}

pub(crate) fn override_subprocess_spawn(spawn: Rc<SpawnOverride>) -> impl Drop {
    SPAWNS.with_borrow_mut(|spawns| spawns.push(spawn.clone()));
    defer(move || {
        SPAWNS.with_borrow_mut(|spawns| {
            if let Some(index) = spawns.iter().rposition(|entry| Rc::ptr_eq(entry, &spawn)) {
                spawns.remove(index);
            }
        });
    })
}

#[test]
fn nested_spawn_overrides_restore_the_previous_factory() {
    let outer: Rc<SpawnOverride> = Rc::new(|_| Err(io::Error::other("outer")));
    let inner: Rc<SpawnOverride> = Rc::new(|_| Err(io::Error::other("inner")));
    let first = override_subprocess_spawn(outer.clone());
    let second = override_subprocess_spawn(inner.clone());
    assert!(Rc::ptr_eq(&current_spawn().unwrap(), &inner));
    drop(second);
    assert!(Rc::ptr_eq(&current_spawn().unwrap(), &outer));
    drop(first);
    assert!(current_spawn().is_none());
}
