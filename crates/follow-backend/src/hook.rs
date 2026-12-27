//! What the Windows hooks decide, apart from the hooks, so it's tested on every
//! system (`the_hook_paths_dont_allocate`).
#![cfg_attr(not(windows), allow(dead_code))]

use follow_core::event::InputEvent;
use follow_core::hub::{Decision, Mods};
use follow_core::keys::Key;
use std::sync::atomic::{AtomicI32, Ordering};

pub(crate) const WHEEL_DELTA: i32 = 120;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Reaction {
    /// To follow-me, with the hub mapping's id if it's the hub's.
    pub send: Option<Option<u16>>,
    pub swallow: bool,
    /// Press and release an unassigned key, so letting go of Alt or Win alone
    /// doesn't open a menu or Start.
    pub mask: bool,
}

/// `fresh` is false for a key's repeats; `physical` false for another
/// program's injected input.
pub(crate) fn react(
    decision: Decision,
    mods: Mods,
    event: &InputEvent,
    fresh: bool,
    physical: bool,
) -> Reaction {
    match decision {
        Decision::Pass => Reaction {
            send: (fresh && physical).then_some(None),
            swallow: false,
            mask: false,
        },
        Decision::Hub { id, swallow } => {
            let pressed = matches!(
                event,
                InputEvent::Key { down: true, .. } | InputEvent::Button { down: true, .. }
            );
            Reaction {
                send: fresh.then_some(Some(id)),
                swallow,
                mask: physical
                    && swallow
                    && fresh
                    && pressed
                    && (mods.has(Mods::ALT) || mods.has(Mods::WIN)),
            }
        }
    }
}

/// Devices differ in the scan codes they send for F13 to F24.
pub(crate) fn f_key_from_vk(vk: u32) -> Option<Key> {
    const VK_F13: u32 = 0x7C;
    const NAMES: [&str; 12] = [
        "F13", "F14", "F15", "F16", "F17", "F18", "F19", "F20", "F21", "F22", "F23", "F24",
    ];
    let name = NAMES.get(usize::try_from(vk.checked_sub(VK_F13)?).ok()?)?;
    Key::from_name(name)
}

/// High-resolution wheels send fractions of a detent, so the remainder is kept.
pub(crate) fn carry_wheel(store: &AtomicI32, delta: i32) -> i32 {
    let total = store.load(Ordering::Relaxed) + delta;
    store.store(total % WHEEL_DELTA, Ordering::Relaxed);
    total / WHEEL_DELTA
}

#[cfg(test)]
mod tests {
    use super::*;
    use follow_core::event::MouseButton;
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

    #[test]
    fn the_hook_paths_dont_allocate() {
        let events = [key("KeyA", true), key("F13", false)];
        let hub = Decision::Hub {
            id: 2,
            swallow: true,
        };
        let wheel = AtomicI32::new(0);
        let before = ALLOCATIONS.with(Cell::get);
        for e in &events {
            for d in [Decision::Pass, hub] {
                std::hint::black_box(react(d, alt(), e, true, true));
            }
        }
        for vk in 0..0x100 {
            std::hint::black_box(f_key_from_vk(vk));
        }
        std::hint::black_box(carry_wheel(&wheel, 40));
        assert_eq!(ALLOCATIONS.with(Cell::get) - before, 0);
    }

    #[test]
    fn high_resolution_wheels_keep_the_remainder() {
        let wheel = AtomicI32::new(0);
        assert_eq!(carry_wheel(&wheel, 40), 0);
        assert_eq!(carry_wheel(&wheel, 40), 0);
        assert_eq!(carry_wheel(&wheel, 40), 1);
        assert_eq!(carry_wheel(&wheel, 250), 2);
        assert_eq!(carry_wheel(&wheel, -10), 0);
        assert_eq!(carry_wheel(&wheel, -240), -2);
    }

    fn key(name: &str, down: bool) -> InputEvent {
        InputEvent::Key {
            key: Key::from_name(name).unwrap(),
            down,
        }
    }

    fn alt() -> Mods {
        Mods(Mods::ALT)
    }

    #[test]
    fn ordinary_input_goes_to_follow_me_once_and_on_to_the_window() {
        let a = key("KeyA", true);
        let pass = |fresh, physical| react(Decision::Pass, Mods::default(), &a, fresh, physical);
        assert_eq!(
            pass(true, true),
            Reaction {
                send: Some(None),
                swallow: false,
                mask: false
            }
        );
        assert_eq!(pass(false, true).send, None, "a repeat isn't sent again");
        assert_eq!(
            pass(true, false).send,
            None,
            "another program's input is never the user's"
        );
    }

    #[test]
    fn a_swallowed_trigger_with_alt_held_is_masked_on_its_press_only() {
        let hub = Decision::Hub {
            id: 3,
            swallow: true,
        };
        let press = react(hub, alt(), &key("Digit1", true), true, true);
        assert_eq!(
            press,
            Reaction {
                send: Some(Some(3)),
                swallow: true,
                mask: true
            }
        );
        assert!(!react(hub, alt(), &key("Digit1", false), true, true).mask);
        let repeat = react(hub, alt(), &key("Digit1", true), false, true);
        assert_eq!(
            (repeat.send, repeat.swallow, repeat.mask),
            (None, true, false)
        );
        assert!(!react(hub, Mods::default(), &key("Digit1", true), true, true).mask);
        let click = InputEvent::Button {
            button: MouseButton::Back,
            down: true,
        };
        assert!(react(hub, alt(), &click, true, true).mask);
    }

    #[test]
    fn passed_through_and_injected_triggers_are_never_masked() {
        let through = Decision::Hub {
            id: 1,
            swallow: false,
        };
        let r = react(through, alt(), &key("F13", true), true, true);
        assert_eq!((r.send, r.swallow, r.mask), (Some(Some(1)), false, false));
        let hub = Decision::Hub {
            id: 1,
            swallow: true,
        };
        let r = react(hub, alt(), &key("F13", true), true, false);
        assert_eq!((r.send, r.swallow, r.mask), (Some(Some(1)), true, false));
    }

    #[test]
    fn f13_to_f24_come_from_their_key_codes() {
        assert_eq!(f_key_from_vk(0x7C), Key::from_name("F13"));
        assert_eq!(f_key_from_vk(0x87), Key::from_name("F24"));
        assert!(f_key_from_vk(0x87).is_some());
        assert_eq!(f_key_from_vk(0x7B), None, "F12 goes by its scan code");
        assert_eq!(f_key_from_vk(0x88), None);
        assert_eq!(f_key_from_vk(0), None);
    }
}
