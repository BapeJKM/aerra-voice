//! Anonymous input generations. No key, coordinate or window handle is retained.
//! A bucket collision can only reject reuse, never authorize a different window.
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::*};

static ACTIVE: AtomicUsize = AtomicUsize::new(0);

/// Input callbacks can skip all destination lookups outside the short lifetime
/// of a recording or a retained reference to a confirmed draft.
pub(super) struct Watch;

impl Watch {
    pub(super) fn begin() -> std::sync::Arc<Self> {
        ACTIVE.fetch_add(1, AcqRel);
        std::sync::Arc::new(Self)
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        ACTIVE.fetch_sub(1, AcqRel);
    }
}

pub fn active() -> bool {
    ACTIVE.load(Acquire) != 0
}

static WATCHING: AtomicBool = AtomicBool::new(false);
static TYPING: [AtomicUsize; 256] = [const { AtomicUsize::new(0) }; 256];
static GENERATION: [AtomicUsize; 256] = [const { AtomicUsize::new(0) }; 256];

fn index(window: usize) -> usize {
    ((window >> 1) ^ (window >> 16)) & 255
}
fn slot(window: usize) -> &'static AtomicUsize {
    &GENERATION[index(window)]
}

pub fn typed(window: usize) {
    TYPING[index(window)].fetch_add(1, AcqRel);
}

pub(super) fn typing(window: usize) -> usize {
    TYPING[index(window)].load(Acquire)
}

pub fn available(on: bool) {
    WATCHING.store(on, Release);
    if !on {
        interrupt(0);
    }
}

pub fn interrupt(window: usize) {
    if window == 0 {
        for counter in &GENERATION {
            counter.fetch_add(1, AcqRel);
        }
    } else {
        slot(window).fetch_add(1, AcqRel);
    }
}

pub(super) fn stamp(window: usize) -> Option<usize> {
    WATCHING.load(Acquire).then(|| slot(window).load(Acquire))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_observe_while_a_target_is_armed() {
        let watch = Watch::begin();
        let other = watch.clone();
        assert!(active());
        drop(watch);
        assert!(active());
        drop(other);
        assert!(!active());
    }

    #[test]
    fn navigation_invalidates_only_matching_window_or_collision() {
        let epoch = |w| slot(w).load(Acquire);
        let before = (epoch(10), epoch(20));
        let keys = typing(10);
        typed(10);
        assert_ne!(typing(10), keys);
        assert_eq!(epoch(10), before.0);
        interrupt(10);
        assert_ne!(epoch(10), before.0);
        assert_eq!(epoch(20), before.1);
        interrupt(0);
        assert_ne!(epoch(20), before.1);
    }
}
