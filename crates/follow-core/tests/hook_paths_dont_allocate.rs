//! CLAUDE.md: no allocation in hook paths, as Windows removes a slow low-level
//! hook and the panic key goes with it. These are what the hooks run.

use follow_core::event::{InputEvent, MouseButton};
use follow_core::hub::{Combo, Matcher};
use follow_core::keys::{Key, KeySet};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

struct Counting;

thread_local! {
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}

// SAFETY: passes everything on to the system allocator.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = ALLOCATIONS.try_with(|n| n.set(n.get() + 1));
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        let _ = ALLOCATIONS.try_with(|n| n.set(n.get() + 1));
        unsafe { System.realloc(ptr, layout, size) }
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

fn allocations_in(f: impl FnOnce()) -> usize {
    let before = ALLOCATIONS.with(Cell::get);
    f();
    ALLOCATIONS.with(Cell::get) - before
}

fn key(name: &str, down: bool) -> InputEvent {
    InputEvent::Key {
        key: Key::from_name(name).unwrap(),
        down,
    }
}

#[test]
fn matching_and_tracking_held_keys_never_allocate() {
    let combo = |s: &str| s.parse::<Combo>().unwrap();
    let mut matcher = Matcher::new();
    matcher.set_table(vec![
        (combo("Ctrl+Alt+Digit1"), 0, false),
        (combo("F13"), 1, true),
        (combo("Ctrl+MouseForward"), 2, false),
    ]);
    // Every modifier down and up, triggers pressed, repeated and released,
    // and more triggers held at once than the matcher has room for.
    let mut events = Vec::new();
    for m in [
        "ControlLeft",
        "ControlRight",
        "AltLeft",
        "AltRight",
        "ShiftLeft",
        "ShiftRight",
        "MetaLeft",
        "MetaRight",
    ] {
        events.push(key(m, true));
    }
    for _ in 0..3 {
        events.extend([key("ControlLeft", true), key("AltLeft", true)]);
        events.extend([
            key("Digit1", true),
            key("Digit1", true),
            key("Digit1", false),
        ]);
        events.extend([
            key("F13", true),
            key("F13", false),
            key("KeyA", true),
            key("KeyA", false),
        ]);
        events.extend([
            InputEvent::Button {
                button: MouseButton::Forward,
                down: true,
            },
            InputEvent::Button {
                button: MouseButton::Forward,
                down: false,
            },
        ]);
    }
    for f in 13..=24 {
        events.push(key(&format!("F{f}"), true));
    }
    for m in [
        "ControlLeft",
        "ControlRight",
        "AltLeft",
        "AltRight",
        "ShiftLeft",
        "ShiftRight",
        "MetaLeft",
        "MetaRight",
    ] {
        events.push(key(m, false));
    }

    let mut held = KeySet::new();
    let n = allocations_in(|| {
        for e in &events {
            if let InputEvent::Key { key, down } = *e {
                let fresh = if down {
                    held.insert(key)
                } else {
                    held.remove(key)
                };
                if !fresh {
                    std::hint::black_box(matcher.repeat(e));
                    continue;
                }
            }
            std::hint::black_box(matcher.on_event(e));
            std::hint::black_box(matcher.mods());
        }
    });
    assert_eq!(n, 0, "the hook path allocated {n} times");
}
