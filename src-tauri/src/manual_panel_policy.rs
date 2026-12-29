//! Local-only ownership of the trusted manual-companion window. No provider
//! surface, browser handle, capture, peer state or persistent preference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Owner {
    pub generation: u64,
    pub room_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Dimensions {
    pub width: f64,
    pub height: f64,
}

pub(crate) const NORMAL_MINIMUM: Dimensions = Dimensions {
    width: 900.0,
    height: 600.0,
};
pub(crate) const PANEL_MINIMUM: Dimensions = Dimensions {
    width: 420.0,
    height: 440.0,
};

/// Reserve room for OS chrome. A small display can retain the docked room
/// rather than silently placing its controls offscreen.
pub(crate) fn panel_size(work_area: Dimensions) -> Option<Dimensions> {
    if !work_area.width.is_finite()
        || !work_area.height.is_finite()
        || work_area.width < PANEL_MINIMUM.width + 64.0
        || work_area.height < PANEL_MINIMUM.height + 80.0
    {
        return None;
    }
    Some(Dimensions {
        width: 520.0_f64.min(work_area.width - 64.0),
        height: 650.0_f64.min(work_area.height - 80.0),
    })
}

#[derive(Debug)]
struct Lease {
    owner: Owner,
    id: String,
    original: Dimensions,
    revision: u64,
    retired: bool,
}

#[derive(Debug, Default)]
pub(crate) struct Panel {
    lease: Option<Lease>,
}

pub(crate) trait LocalWindow {
    fn set_minimum(&self, size: Dimensions) -> bool;
    fn resize(&self, size: Dimensions) -> bool;
    /// False also covers an OS request that has not confirmed its actual flag.
    fn set_floating(&self, value: bool) -> bool;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Outcome {
    Floating,
    Docked,
    RestoreNeeded,
    Refused,
}

impl Panel {
    pub(crate) fn open(
        &mut self,
        window: &impl LocalWindow,
        owner: Owner,
        id: String,
        revision: u64,
        original: Dimensions,
        target: Dimensions,
    ) -> Outcome {
        if self.lease.is_some()
            || !original.width.is_finite()
            || !original.height.is_finite()
            || original.width < NORMAL_MINIMUM.width
            || original.height < NORMAL_MINIMUM.height
            || target.width < PANEL_MINIMUM.width
            || target.height < PANEL_MINIMUM.height
        {
            return Outcome::Refused;
        }
        // Register before any side effect; partial changes retain a recovery
        // owner instead of permitting another overlapping lease.
        self.lease = Some(Lease {
            owner,
            id,
            original,
            revision,
            retired: false,
        });
        if window.set_minimum(PANEL_MINIMUM) && window.resize(target) && window.set_floating(true) {
            Outcome::Floating
        } else {
            self.restore(window)
        }
    }

    pub(crate) fn close(&mut self, window: &impl LocalWindow, id: &str) -> Outcome {
        if self.lease.as_ref().is_some_and(|lease| lease.id == id) {
            self.restore(window)
        } else {
            // A late close must never dock a newer conversation's panel.
            Outcome::Docked
        }
    }

    pub(crate) fn observe(&mut self, owner: Option<&Owner>, revision: u64) -> bool {
        let Some(lease) = &mut self.lease else {
            return false;
        };
        if !lease.retired && revision >= lease.revision && owner != Some(&lease.owner) {
            lease.retired = true;
            true
        } else {
            false
        }
    }

    pub(crate) fn has_lease(&self) -> bool {
        self.lease.is_some()
    }

    pub(crate) fn retired_lease(&self) -> Option<String> {
        self.lease
            .as_ref()
            .filter(|lease| lease.retired)
            .map(|lease| lease.id.clone())
    }

    pub(crate) fn restore(&mut self, window: &impl LocalWindow) -> Outcome {
        let Some(lease) = &mut self.lease else {
            return Outcome::Docked;
        };
        lease.retired = true;
        // Lower the actual window first; never keep floating while trying to
        // restore geometry. Attempt all three operations even if one fails.
        let lowered = window.set_floating(false);
        let minimum = window.set_minimum(NORMAL_MINIMUM);
        let resized = window.resize(lease.original);
        if lowered && minimum && resized {
            self.lease = None;
            Outcome::Docked
        } else {
            Outcome::RestoreNeeded
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    #[derive(Default)]
    struct TestWindow {
        calls: RefCell<Vec<&'static str>>,
        fail: Cell<Option<&'static str>>,
    }
    impl TestWindow {
        fn op(&self, name: &'static str) -> bool {
            self.calls.borrow_mut().push(name);
            self.fail.get() != Some(name)
        }
    }
    impl LocalWindow for TestWindow {
        fn set_minimum(&self, size: Dimensions) -> bool {
            self.op(if size == PANEL_MINIMUM {
                "panel minimum"
            } else {
                "normal minimum"
            })
        }
        fn resize(&self, size: Dimensions) -> bool {
            self.op(if size.width == 520.0 {
                "compact"
            } else {
                "original"
            })
        }
        fn set_floating(&self, value: bool) -> bool {
            self.op(if value { "raise" } else { "lower" })
        }
    }
    fn owner(g: u64) -> Owner {
        Owner {
            generation: g,
            room_id: format!("room-{g}"),
        }
    }
    fn open(p: &mut Panel, w: &TestWindow, o: Owner, id: &str) -> Outcome {
        p.open(
            w,
            o,
            id.into(),
            10,
            Dimensions {
                width: 1024.0,
                height: 700.0,
            },
            panel_size(Dimensions {
                width: 1280.0,
                height: 800.0,
            })
            .unwrap(),
        )
    }
    #[test]
    fn exact_close_and_no_replacement_overlap() {
        let mut p = Panel::default();
        let w = TestWindow::default();
        assert!(!p.has_lease());
        assert_eq!(open(&mut p, &w, owner(1), "old"), Outcome::Floating);
        assert!(p.has_lease());
        assert_eq!(open(&mut p, &w, owner(2), "new"), Outcome::Refused);
        assert_eq!(p.close(&w, "new"), Outcome::Docked);
        assert_eq!(w.calls.borrow().len(), 3);
        assert_eq!(p.close(&w, "old"), Outcome::Docked);
        assert_eq!(
            &w.calls.borrow()[3..],
            &["lower", "normal minimum", "original"]
        );
        assert_eq!(open(&mut p, &w, owner(2), "new"), Outcome::Floating);
        assert_eq!(p.close(&w, "old"), Outcome::Docked);
        assert_eq!(w.calls.borrow().last(), Some(&"raise"));
    }
    #[test]
    fn privacy_or_room_change_retires_only_current_revision() {
        let mut p = Panel::default();
        let w = TestWindow::default();
        assert_eq!(open(&mut p, &w, owner(1), "old"), Outcome::Floating);
        assert!(!p.observe(None, 9));
        assert!(!p.observe(Some(&owner(1)), 10));
        assert!(p.observe(None, 11));
        assert!(!p.observe(None, 12));
        assert!(!p.observe(Some(&owner(1)), 13));
        assert!(p.retired_lease().is_some());
        assert_eq!(p.restore(&w), Outcome::Docked);
        assert!(!p.retired_lease().is_some());
    }
    #[test]
    fn partial_start_and_failed_restore_keep_a_recovery_owner() {
        let mut p = Panel::default();
        let w = TestWindow::default();
        w.fail.set(Some("raise"));
        assert_eq!(open(&mut p, &w, owner(1), "old"), Outcome::Docked);
        assert_eq!(
            &w.calls.borrow()[3..],
            &["lower", "normal minimum", "original"]
        );
        w.fail.set(None);
        assert_eq!(open(&mut p, &w, owner(1), "next"), Outcome::Floating);
        w.fail.set(Some("lower"));
        assert_eq!(p.close(&w, "next"), Outcome::RestoreNeeded);
        assert!(p.retired_lease().is_some());
        assert_eq!(open(&mut p, &w, owner(1), "new"), Outcome::Refused);
        w.fail.set(None);
        assert_eq!(p.close(&w, "next"), Outcome::Docked);
    }
    #[test]
    fn small_displays_and_nonfinite_sizes_refuse() {
        assert!(panel_size(Dimensions {
            width: 483.0,
            height: 800.0
        })
        .is_none());
        assert!(panel_size(Dimensions {
            width: 800.0,
            height: 519.0
        })
        .is_none());
        assert!(panel_size(Dimensions {
            width: f64::NAN,
            height: 800.0
        })
        .is_none());
        assert_eq!(
            panel_size(Dimensions {
                width: 520.0,
                height: 560.0
            }),
            Some(Dimensions {
                width: 456.0,
                height: 480.0
            })
        );
    }
}
