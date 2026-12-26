//! Native HLS current-frame readback. Asynchronous requests leave the
//! existing owner free to consume every queued software frame. No new
//! decoder, thread, network authority, or playback command.
use super::{MpvEvent, MpvFns, MpvHandle};
use std::ffi::{c_char, c_int, c_void, CStr};
use std::time::{Duration, Instant};

const REPLY: c_int = 3;
pub(super) const STOP_REQUEST: u64 = u64::MAX;
const FLAG: c_int = 3;
const INT64: c_int = 4;
const DOUBLE: c_int = 5;
const STRING: c_int = 1;
// Preserve the existing ordinary batch stride and field IDs. The spare
// tenth ID is used only by the lost-output eligibility probe.
const N: usize = 10;
const BATCH_STRIDE: u64 = 10;
const CLOCK: usize = 0;
const SEEKING: usize = 1;
const PAUSE: usize = 2;
const ENTRY: usize = 3;
const WIDTH: usize = 4;
const HEIGHT: usize = 5;
const DURATION: usize = 6;
const SEEKABLE: usize = 7;
const PATH: usize = 8;
const DROPS: usize = 9;
const FIELDS: [(&CStr, c_int); N] = [
    (c"time-pos", DOUBLE),
    (c"seeking", FLAG),
    (c"pause", FLAG),
    (c"playlist/0/id", INT64),
    (c"video-params/w", INT64),
    (c"video-params/h", INT64),
    (c"duration", DOUBLE),
    (c"seekable", FLAG),
    (c"path", STRING),
    (c"frame-drop-count", INT64),
];
const fn bit(idx: usize) -> u16 {
    1 << idx
}
const BASIC: u16 = bit(CLOCK) | bit(SEEKING) | bit(PAUSE) | bit(ENTRY);
const GEOMETRY: u16 = bit(WIDTH) | bit(HEIGHT);
const SOURCE: u16 = bit(DURATION) | bit(SEEKABLE) | bit(PATH);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Purpose {
    Initial,
    Preload,
    Seek,
    Reopen,
    Reconfigure,
    LostOutputEligibility,
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Sample {
    pub position: Option<u64>,
    pub seeking: Option<bool>,
    pub paused: Option<bool>,
    pub entry: Option<i64>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub duration: Option<u64>,
    pub seekable: Option<bool>,
    pub owned_path: Option<bool>,
    pub drop_count: Option<u64>,
}
#[repr(C)]
struct Event {
    kind: c_int,
    error: c_int,
    userdata: u64,
    data: *const c_void,
}
#[repr(C)]
struct Property {
    name: *const c_char,
    format: c_int,
    data: *const c_void,
}

pub(super) fn start_entry(event: MpvEvent) -> Option<i64> {
    let native = unsafe { event.cast::<Event>().as_ref() }?;
    if native.kind != 6 {
        return None;
    }
    unsafe { native.data.cast::<i64>().as_ref().copied() }.filter(|v| *v > 0)
}

fn millis(raw: f64) -> Option<u64> {
    if !(raw.is_finite() && raw >= 0.0 && raw <= u64::MAX as f64 / 1000.0) {
        return None;
    }
    Some((raw * 1000.0) as u64)
}
impl Sample {
    unsafe fn apply(&mut self, idx: usize, p: &Property) -> bool {
        let (name, format) = FIELDS[idx];
        if p.name.is_null()
            || p.data.is_null()
            || p.format != format
            || CStr::from_ptr(p.name) != name
        {
            return false;
        }
        match idx {
            CLOCK => {
                self.position = millis(*p.data.cast::<f64>());
                self.position.is_some()
            }
            DURATION => {
                self.duration = millis(*p.data.cast::<f64>()).filter(|v| *v > 0);
                self.duration.is_some()
            }
            SEEKING | PAUSE | SEEKABLE => {
                let flag = match *p.data.cast::<c_int>() {
                    0 => false,
                    1 => true,
                    _ => return false,
                };
                match idx {
                    SEEKING => self.seeking = Some(flag),
                    PAUSE => self.paused = Some(flag),
                    _ => self.seekable = Some(flag),
                }
                true
            }
            DROPS => {
                self.drop_count = u64::try_from(*p.data.cast::<i64>()).ok();
                self.drop_count.is_some()
            }
            ENTRY | WIDTH | HEIGHT => {
                let value = *p.data.cast::<i64>();
                if value <= 0 {
                    return false;
                }
                match idx {
                    ENTRY => self.entry = Some(value),
                    WIDTH => self.width = Some(value),
                    _ => self.height = Some(value),
                }
                true
            }
            PATH => {
                let ptr = *p.data.cast::<*const c_char>();
                if ptr.is_null() {
                    return false;
                }
                self.owned_path = Some(CStr::from_ptr(ptr) == super::DIRECT_RESOURCE);
                true
            }
            _ => false,
        }
    }
}

#[derive(Debug)]
struct Batch {
    base: u64,
    purpose: Purpose,
    epoch: u64,
    frame: u64,
    waiting: u16,
    invalid: bool,
    sample: Sample,
}
#[derive(Default)]
pub(super) struct Readback {
    next: u64,
    generation: u64,
    serial: u64,
    frame: Option<Instant>,
    active: Option<Batch>,
    last_requested: Option<(u64, u64, Purpose)>,
    retry_after: Option<Instant>,
    pub last: Option<Sample>,
    pub entry: Option<i64>,
    pub loaded: bool,
    pub restarted: bool,
    pub invalid: bool,
    pub loading_entry: Option<i64>,
}
impl Readback {
    // Keep a retired outstanding batch until its exact queued replies drain.
    // At most nine requests, including across rapid successor seeks.
    pub fn retire(&mut self, clear_frame: bool) {
        self.generation = self.generation.wrapping_add(1);
        #[cfg(test)]
        super::hls_frame::ring(super::hls_frame::Record::new(
            "sample-retire-generation-serial-clear",
            self.generation,
            self.serial,
            clear_frame as u64,
            0,
        ));
        self.last = None;
        self.last_requested = None;
        self.retry_after = None;
        self.invalid = false;
        if clear_frame {
            self.frame = None;
        }
    }
    pub fn load(&mut self) {
        self.retire(true);
        self.entry = None;
        self.loading_entry = None;
        self.loaded = false;
        self.restarted = false;
    }
    pub fn frame(&mut self) {
        self.serial = self.serial.wrapping_add(1);
        #[cfg(test)]
        super::hls_frame::ring(super::hls_frame::Record::new(
            "actual-current-frame-generation-serial",
            self.generation,
            self.serial,
            0,
            0,
        ));
        self.frame = Some(Instant::now());
        self.retry_after = None;
    }
    pub fn has_frame(&self) -> bool {
        self.frame.is_some()
    }
    pub fn overflow(&mut self) {
        self.active = None;
        self.retire(true);
        self.invalid = true;
    }
    pub fn consume(&mut self, event: MpvEvent) {
        let Some(e) = (unsafe { event.cast::<Event>().as_ref() }) else {
            self.overflow();
            return;
        };
        if e.kind == 24 {
            self.overflow();
            return;
        }
        if e.kind != REPLY {
            return;
        }
        let Some(batch) = self.active.as_mut() else {
            return;
        };
        let Some(idx) = e
            .userdata
            .checked_sub(batch.base)
            .and_then(|v| usize::try_from(v).ok())
            .filter(|v| *v < N)
        else {
            return;
        };
        let mask = bit(idx);
        if batch.waiting & mask == 0 {
            return;
        }
        batch.waiting &= !mask;
        if e.error < 0
            || !unsafe {
                e.data
                    .cast::<Property>()
                    .as_ref()
                    .is_some_and(|p| batch.sample.apply(idx, p))
            }
        {
            batch.invalid = true;
        }
        #[cfg(test)]
        super::hls_frame::ring(
            super::hls_frame::Record::new(
                "typed-property-reply-batch-field-waiting-invalid",
                batch.base,
                idx as u64,
                batch.waiting as u64,
                batch.invalid as u64,
            )
            .sample(batch.sample)
            .purpose(batch.purpose),
        );
    }
    pub fn request(&mut self, handle: MpvHandle, fns: &MpvFns, purpose: Purpose, geometry: bool) {
        if self.invalid
            || self.active.is_some()
            || self.retry_after.is_some_and(|at| Instant::now() < at)
            || self.last_requested == Some((self.generation, self.serial, purpose))
        {
            return;
        }
        let Some(get) = fns.mpv_get_property_async else {
            if purpose != Purpose::LostOutputEligibility {
                self.invalid = true;
            }
            return;
        };
        let Some(base) = self
            .next
            .checked_add(BATCH_STRIDE)
            .filter(|base| *base < STOP_REQUEST - DROPS as u64)
        else {
            if purpose != Purpose::LostOutputEligibility {
                self.invalid = true;
            }
            return;
        };
        self.next = base;
        let mask = if purpose == Purpose::LostOutputEligibility {
            BASIC | bit(DROPS)
        } else if purpose == Purpose::Preload {
            bit(ENTRY) | GEOMETRY | SOURCE
        } else if matches!(
            purpose,
            Purpose::Initial | Purpose::Reopen | Purpose::Reconfigure
        ) {
            BASIC | GEOMETRY | SOURCE
        } else {
            BASIC | if geometry { GEOMETRY } else { 0 }
        };
        let mut batch = Batch {
            base,
            purpose,
            epoch: self.generation,
            frame: self.serial,
            waiting: mask,
            invalid: false,
            sample: Sample::default(),
        };
        self.last_requested = Some((self.generation, self.serial, purpose));
        #[cfg(test)]
        let submitted = Instant::now();
        for (idx, (name, format)) in FIELDS.iter().enumerate() {
            if mask & bit(idx) != 0
                && unsafe { get(handle, base + idx as u64, name.as_ptr(), *format) } < 0
            {
                batch.waiting &= !bit(idx);
                batch.invalid = true;
            }
        }
        #[cfg(test)]
        super::hls_frame::trace(|| {
            format!("async HLS request purpose={purpose:?} generation={} frame={} batch={base} waiting={} submitUs={}",self.generation,self.serial,batch.waiting,submitted.elapsed().as_micros())
        });
        #[cfg(test)]
        super::hls_frame::ring(
            super::hls_frame::Record::new(
                "sample-submit-generation-serial-batch-waiting",
                self.generation,
                self.serial,
                batch.base,
                batch.waiting as u64,
            )
            .purpose(purpose),
        );
        self.active = Some(batch);
    }
    // One optional eligibility batch, never a frame/readiness sample.
    // Return true when considered, even if the native property is absent,
    // so the owning original operation cannot query repeatedly.
    pub fn request_lost_eligibility(&mut self, handle: MpvHandle, fns: &MpvFns) -> bool {
        if self.invalid || self.active.is_some() || self.has_frame() {
            return false;
        }
        self.request(handle, fns, Purpose::LostOutputEligibility, false);
        true
    }

    pub fn take(&mut self, purpose: Purpose) -> Option<Result<(Sample, bool), ()>> {
        if self.active.as_ref().is_none_or(|b| b.waiting != 0) {
            return None;
        }
        let b = self.active.take()?;
        #[cfg(test)]
        super::hls_frame::ring(
            super::hls_frame::Record::new(
                "sample-take-epoch-current-frame-current",
                b.epoch,
                self.generation,
                b.frame,
                self.serial,
            )
            .sample(b.sample)
            .purpose(b.purpose),
        );
        if b.epoch != self.generation || b.purpose != purpose {
            return None;
        }
        let current = b.frame == self.serial;
        if !current
            && (purpose != Purpose::Seek
                || b.invalid
                || b.sample.paused != Some(false)
                || b.sample.seeking != Some(false))
        {
            return None;
        }
        if b.invalid {
            // An unavailable optional eligibility sample cannot invalidate
            // a later genuine ordinary frame from the same current owner.
            if purpose != Purpose::LostOutputEligibility {
                self.invalid = true;
            }
            return Some(Err(()));
        }
        #[cfg(test)]
        super::hls_frame::trace(|| {
            format!("async HLS reply purpose={purpose:?} generation={} frame={} current={current} batch={} sample={:?}",self.generation,self.serial,b.base,b.sample)
        });
        Some(Ok((b.sample, current)))
    }
    // Only a temporary current native state may request another sample
    // of the same frame; never reissue a seek or extend its deadline.
    pub fn retry_current(&mut self, purpose: Purpose) {
        if self.last_requested == Some((self.generation, self.serial, purpose))
            && self.active.is_none()
        {
            self.last_requested = None;
            self.retry_after = Some(Instant::now() + Duration::from_millis(50));
        }
    }
    pub fn drain_retired(&mut self) {
        if self
            .active
            .as_ref()
            .is_some_and(|b| b.waiting == 0 && b.epoch != self.generation)
        {
            self.active = None;
        }
    }
    pub fn confirm(&mut self, sample: Sample) {
        self.entry = sample.entry;
        self.loading_entry = sample.entry;
        self.loaded = true;
        self.restarted = true;
        self.last = Some(sample)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn reply(
        r: &mut Readback,
        id: u64,
        name: &CStr,
        format: c_int,
        data: *const c_void,
        error: c_int,
    ) {
        let p = Property {
            name: name.as_ptr(),
            format,
            data,
        };
        let event = Event {
            kind: REPLY,
            error,
            userdata: id,
            data: (&p as *const Property).cast(),
        };
        r.consume((&event as *const Event).cast());
    }
    #[test]
    fn lost_output_eligibility_is_optional_current_only_and_never_frame_proof() {
        assert_eq!(BATCH_STRIDE, 10);
        assert_eq!(BASIC.count_ones(), 4);
        assert_eq!((BASIC | GEOMETRY | SOURCE).count_ones(), 9);
        assert_eq!((BASIC | bit(DROPS)).count_ones(), 5);
        let mut r = Readback::default();
        let batch = |generation, serial, base| Batch {
            base,
            purpose: Purpose::LostOutputEligibility,
            epoch: generation,
            frame: serial,
            waiting: bit(DROPS),
            invalid: false,
            sample: Sample::default(),
        };
        let two = 2i64;
        let zero = 0i64;
        let negative = -1i64;
        r.active = Some(batch(r.generation, r.serial, 10));
        reply(
            &mut r,
            10 + DROPS as u64,
            c"frame-drop-count",
            INT64,
            (&zero as *const i64).cast(),
            0,
        );
        let (s, current) = r.take(Purpose::LostOutputEligibility).unwrap().unwrap();
        assert!(current && s.drop_count == Some(0));
        assert!(!r.has_frame() && r.last.is_none() && !r.invalid);
        r.active = Some(batch(r.generation, r.serial, 20));
        reply(
            &mut r,
            20 + DROPS as u64,
            c"frame-drop-count",
            INT64,
            (&negative as *const i64).cast(),
            0,
        );
        assert!(r.take(Purpose::LostOutputEligibility).unwrap().is_err());
        assert!(!r.invalid && !r.has_frame() && r.last.is_none());
        r.active = Some(batch(r.generation, r.serial, 30));
        reply(
            &mut r,
            30 + DROPS as u64,
            c"frame-drop-count",
            INT64,
            (&two as *const i64).cast(),
            -1,
        );
        assert!(r.take(Purpose::LostOutputEligibility).unwrap().is_err());
        assert!(!r.invalid);
        r.active = Some(batch(r.generation, r.serial, 40));
        r.frame();
        reply(
            &mut r,
            40 + DROPS as u64,
            c"frame-drop-count",
            INT64,
            (&two as *const i64).cast(),
            0,
        );
        assert!(r.take(Purpose::LostOutputEligibility).is_none());
        assert!(r.has_frame() && !r.invalid && r.last.is_none());
        r.retire(true);
        r.active = Some(batch(r.generation, r.serial, 50));
        r.retire(true);
        reply(
            &mut r,
            50 + DROPS as u64,
            c"frame-drop-count",
            INT64,
            (&two as *const i64).cast(),
            0,
        );
        assert!(r.take(Purpose::LostOutputEligibility).is_none());
        assert!(!r.has_frame() && !r.invalid);
        r.active = Some(batch(r.generation, r.serial, 60));
        reply(
            &mut r,
            60 + DROPS as u64,
            c"frame-drop-count",
            INT64,
            (&two as *const i64).cast(),
            0,
        );
        // A real frame took priority; ordinary sample cannot consume the
        // optional result as proof, and the normal reader stays healthy.
        r.frame();
        assert!(r.take(Purpose::Seek).is_none());
        assert!(!r.invalid && r.last.is_none());
    }

    #[test]
    fn typed_async_reply_rejects_stale_out_of_order_duplicates_and_errors() {
        let mut r = Readback {
            active: Some(Batch {
                base: 10,
                purpose: Purpose::Seek,
                epoch: 0,
                frame: 0,
                waiting: BASIC,
                invalid: false,
                sample: Sample::default(),
            }),
            ..Readback::default()
        };
        let no: c_int = 0;
        let yes: c_int = 1;
        let entry = 7i64;
        let clock = 127.787f64;
        reply(
            &mut r,
            999,
            c"time-pos",
            DOUBLE,
            (&clock as *const f64).cast(),
            0,
        );
        reply(
            &mut r,
            10 + ENTRY as u64,
            c"playlist/0/id",
            INT64,
            (&entry as *const i64).cast(),
            0,
        );
        reply(
            &mut r,
            10 + PAUSE as u64,
            c"pause",
            FLAG,
            (&yes as *const c_int).cast(),
            0,
        );
        reply(
            &mut r,
            10 + PAUSE as u64,
            c"pause",
            FLAG,
            (&no as *const c_int).cast(),
            0,
        );
        reply(
            &mut r,
            10 + SEEKING as u64,
            c"seeking",
            FLAG,
            (&no as *const c_int).cast(),
            0,
        );
        assert!(r.take(Purpose::Seek).is_none());
        reply(
            &mut r,
            10,
            c"time-pos",
            DOUBLE,
            (&clock as *const f64).cast(),
            0,
        );
        let (s, current) = r.take(Purpose::Seek).unwrap().unwrap();
        assert!(current);
        assert_eq!(
            (s.position, s.paused, s.seeking, s.entry),
            (Some(127787), Some(true), Some(false), Some(7))
        );
        r.active = Some(Batch {
            base: 100,
            purpose: Purpose::Seek,
            epoch: r.generation,
            frame: r.serial,
            waiting: bit(CLOCK),
            invalid: false,
            sample: Sample::default(),
        });
        r.retire(true);
        reply(
            &mut r,
            100,
            c"time-pos",
            DOUBLE,
            (&clock as *const f64).cast(),
            0,
        );
        assert!(r.take(Purpose::Seek).is_none());
        r.active = Some(Batch {
            base: 200,
            purpose: Purpose::Seek,
            epoch: r.generation,
            frame: r.serial,
            waiting: bit(CLOCK),
            invalid: false,
            sample: Sample::default(),
        });
        reply(
            &mut r,
            200,
            c"duration",
            DOUBLE,
            (&clock as *const f64).cast(),
            0,
        );
        assert!(r.take(Purpose::Seek).unwrap().is_err());
        assert!(r.invalid);
        r.retire(true);
        r.active = Some(Batch {
            base: 300,
            purpose: Purpose::Seek,
            epoch: r.generation,
            frame: r.serial,
            waiting: bit(CLOCK),
            invalid: false,
            sample: Sample::default(),
        });
        reply(
            &mut r,
            300,
            c"time-pos",
            DOUBLE,
            (&clock as *const f64).cast(),
            -10,
        );
        assert!(r.take(Purpose::Seek).unwrap().is_err());
        r.overflow();
        assert!(r.invalid && r.active.is_none() && !r.has_frame());
        r.retire(true);
        r.active = Some(Batch {
            base: 400,
            purpose: Purpose::Seek,
            epoch: r.generation,
            frame: r.serial,
            waiting: bit(CLOCK),
            invalid: false,
            sample: Sample::default(),
        });
        reply(
            &mut r,
            400,
            c"time-pos",
            INT64,
            (&entry as *const i64).cast(),
            0,
        );
        assert!(r.take(Purpose::Seek).unwrap().is_err());
        r.retire(true);
        let sample = Sample {
            position: Some(127787),
            paused: Some(true),
            seeking: Some(false),
            entry: Some(7),
            ..Default::default()
        };
        r.active = Some(Batch {
            base: 500,
            purpose: Purpose::Seek,
            epoch: r.generation,
            frame: r.serial,
            waiting: 0,
            invalid: false,
            sample,
        });
        r.frame();
        assert!(r.take(Purpose::Seek).is_none());
        r.active = Some(Batch {
            base: 600,
            purpose: Purpose::Seek,
            epoch: r.generation,
            frame: r.serial,
            waiting: 0,
            invalid: false,
            sample: Sample {
                paused: Some(false),
                ..sample
            },
        });
        r.frame();
        let (_, current) = r.take(Purpose::Seek).unwrap().unwrap();
        assert!(!current); // only earlier actual playing observation, never publication
    }
}
