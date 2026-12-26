//! v7-only cached actual AAC access-unit proof before room publication.
//! No URL, network, audio output or room/native Play; the existing selected
//! source and genuine paused video frame are independently required.
use super::*;
use std::io::Read;
#[cfg(target_os = "macos")]
use std::path::Path;
use std::path::PathBuf;

// Exact already staged signed portable runtime. A future native runtime
// upgrade must deliberately reverify the closure and update these pins.
const LIBRARIES: [(&str, &str); 13] = [
    (
        "libass.9.dylib",
        "02807c19dce687e45e15fe60aa4cfe9e7f1830d7112a969b0708ff29a2690417",
    ),
    (
        "libavcodec.62.dylib",
        "1c357de4bb9e64d566da6d25abbf10e7e873014f293033419f2ebc45f2f6f904",
    ),
    (
        "libavfilter.11.dylib",
        "a309cdabd4c476ee2f070e80cee28fbdc347ec140506bd0236af9eb700987eb2",
    ),
    (
        "libavformat.62.dylib",
        "8ba716d4e2d115c828686d14df11b0cce8789f6e449be0d28cc56013dd2b6c4c",
    ),
    (
        "libavutil.60.dylib",
        "ba25d161b8eb555383e5964d9ce9d739d48b6e2ba51f246517aab7439d6223cf",
    ),
    (
        "libfreetype.6.dylib",
        "372fac11c9b821982c8449ef22fc2ad2e0291f402139cc0cced6632575c9bab3",
    ),
    (
        "libfribidi.0.dylib",
        "025d6dc693d40e974d2dfff774fb04c62f3ce6407805a780cc63f211a68fedc9",
    ),
    (
        "libharfbuzz.0.dylib",
        "806ba05760269d41e8053e5c45e962374066b6eedbc3106a3be87b3efa96ec90",
    ),
    (
        "libmpv.dylib",
        "fcd1208a3cc997f5debb66f646dde0dd71bf3a18c4011f7bef7dd503aab6d32f",
    ),
    (
        "libplacebo.360.dylib",
        "64e19544af877d9d4ebc7ad96d9764a15e5ad1c88503377b4ba7a4324b246802",
    ),
    (
        "libpng16.16.dylib",
        "2b4fcc036f5c519d15fe859f293ee696bb2cf4bfe19b2e99a0554b40dfb541d9",
    ),
    (
        "libswresample.6.dylib",
        "72f5261d3ee96299b023c2a302edbfb13dfeeec932ebc32aaec528a6780f43ca",
    ),
    (
        "libswscale.9.dylib",
        "a928264b33c1f7fcbc1b3b3cd5847170aa6fa7282af78cb44df99a8aca2ee73c",
    ),
];
const LIB_LIMIT: u64 = 16 * 1024 * 1024;
pub(super) const RAW_LIMIT: usize = 8184;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct AudioConfig {
    pub asc: [u8; 2],
    pub rate: u32,
}
impl AudioConfig {
    fn frame(self, raw: &[u8]) -> Result<Vec<u8>, DirectError> {
        let config = u16::from_be_bytes(self.asc);
        let object = (config >> 11) as u8;
        let index = ((config >> 7) & 15) as u8;
        let channels = ((config >> 3) & 15) as u8;
        let rate = [
            96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350,
        ]
        .get(usize::from(index))
        .ok_or(BAD)?;
        if object != 2
            || !(1..=2).contains(&channels)
            || config & 7 != 0
            || *rate != self.rate
            || !(1..=RAW_LIMIT).contains(&raw.len())
        {
            return Err(BAD);
        }
        let length = raw.len() + 7;
        Ok([
            &[
                0xff,
                0xf1,
                ((object - 1) << 6) | (index << 2) | (channels >> 2),
                ((channels & 3) << 6) | ((length >> 11) as u8 & 3),
                (length >> 3) as u8,
                ((length as u8 & 7) << 5) | 0x1f,
                0xfc,
            ][..],
            raw,
        ]
        .concat())
    }
}
#[derive(Clone)]
pub(super) struct RuntimePin {
    directory: PathBuf,
}
impl RuntimePin {
    pub(super) fn resolve() -> Result<Self, DirectError> {
        #[cfg(not(all(feature = "mpv", target_os = "macos")))]
        return Err(DirectError::Unsupported);
        #[cfg(all(feature = "mpv", target_os = "macos"))]
        {
            let executable = std::env::current_exe().map_err(|_| DirectError::Unsupported)?;
            let parent = executable.parent().ok_or(DirectError::Unsupported)?;
            // Packaged path only. No system search or environment override.
            let directory = if parent.file_name().is_some_and(|n| n == "MacOS")
                && parent
                    .parent()
                    .and_then(Path::file_name)
                    .is_some_and(|n| n == "Contents")
            {
                parent
                    .parent()
                    .ok_or(DirectError::Unsupported)?
                    .join("Resources/mpv_runtime")
            } else {
                #[cfg(any(test, debug_assertions))]
                {
                    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("mpv_runtime")
                }
                #[cfg(not(any(test, debug_assertions)))]
                {
                    return Err(DirectError::Unsupported);
                }
            };
            let pin = Self { directory };
            pin.verify()?;
            Ok(pin)
        }
    }
    pub(super) fn verify(&self) -> Result<(), DirectError> {
        let err = |_| DirectError::Unsupported;
        let md = std::fs::symlink_metadata(&self.directory).map_err(err)?;
        if !md.is_dir() || self.directory.canonicalize().map_err(err)? != self.directory {
            return Err(DirectError::Unsupported);
        }
        let mut names = 0usize;
        for (index, entry) in std::fs::read_dir(&self.directory).map_err(err)?.enumerate() {
            if index >= 32 {
                return Err(DirectError::Unsupported);
            }
            let entry = entry.map_err(err)?;
            let path = entry.path();
            if path.extension().is_some_and(|x| x == "dylib") {
                if !LIBRARIES.iter().any(|(name, _)| entry.file_name() == *name) {
                    return Err(DirectError::Unsupported);
                }
                names += 1;
                if names > LIBRARIES.len() {
                    return Err(DirectError::Unsupported);
                }
            }
        }
        if names != LIBRARIES.len() {
            return Err(DirectError::Unsupported);
        }
        for (name, expected) in LIBRARIES {
            let path = self.directory.join(name);
            let meta = std::fs::symlink_metadata(&path).map_err(err)?;
            if !meta.is_file()
                || !(1..=LIB_LIMIT).contains(&meta.len())
                || path.canonicalize().map_err(err)? != path
            {
                return Err(DirectError::Unsupported);
            }
            let mut file = std::fs::File::open(&path).map_err(err)?;
            let mut digest = Sha256::new();
            let mut buf = [0u8; 32768];
            let mut total = 0u64;
            loop {
                let n = file.read(&mut buf).map_err(err)?;
                if n == 0 {
                    break;
                }
                total += n as u64;
                if total > meta.len() {
                    return Err(DirectError::Unsupported);
                }
                digest.update(&buf[..n]);
            }
            if total != meta.len() || format!("{:x}", digest.finalize()) != expected {
                return Err(DirectError::Unsupported);
            }
        }
        Ok(())
    }
    pub(super) fn verified_mpv_path(&self) -> Result<PathBuf, DirectError> {
        self.verify()?;
        Ok(self.directory.join("libmpv.dylib"))
    }
    pub(super) fn matches_mpv_symbol(
        &self,
        symbol: *const std::ffi::c_void,
    ) -> Result<(), DirectError> {
        self.matches_symbol(symbol, "libmpv.dylib")
    }
    fn matches_symbol(
        &self,
        symbol: *const std::ffi::c_void,
        name: &str,
    ) -> Result<(), DirectError> {
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (symbol, name);
            Err(DirectError::Unsupported)
        }
        #[cfg(target_os = "macos")]
        {
            use std::os::unix::ffi::OsStrExt;
            if symbol.is_null() {
                return Err(DirectError::Unsupported);
            }
            // dladdr reports the actual owning image of the resolved symbol.
            // No path or private payload is logged.
            let mut info: libc::Dl_info = unsafe { std::mem::zeroed() };
            if unsafe { libc::dladdr(symbol, &mut info) } == 0 || info.dli_fname.is_null() {
                return Err(DirectError::Unsupported);
            }
            let bytes = unsafe { std::ffi::CStr::from_ptr(info.dli_fname) }.to_bytes();
            let actual = Path::new(std::ffi::OsStr::from_bytes(bytes))
                .canonicalize()
                .map_err(|_| DirectError::Unsupported)?;
            if actual != self.directory.join(name) {
                return Err(DirectError::Unsupported);
            }
            Ok(())
        }
    }
    pub(super) fn prove(
        &self,
        config: AudioConfig,
        raw: &[u8],
        cancel: &AtomicBool,
        deadline: Instant,
    ) -> Result<(), DirectError> {
        audio_budget(cancel, deadline)?;
        let framed = config.frame(raw)?;
        self.verify()?;
        audio_budget(cancel, deadline)?;
        #[cfg(all(feature = "mpv", target_os = "macos"))]
        {
            decoder::prove(self, config.rate, &framed, cancel, deadline)
        }
        #[cfg(not(all(feature = "mpv", target_os = "macos")))]
        {
            let _ = framed;
            Err(DirectError::Unsupported)
        }
    }
}

pub(super) struct MasterAudio {
    pub config: AudioConfig,
    pub start: u64,
    pub length: usize,
    pub runtime: RuntimePin,
}
impl MasterAudio {
    // The coordinates name one already validated sample in the first virtual
    // fragment (after skipped leading boxes). Only already inspected bytes or
    // resident immutable cache blocks may satisfy the exact sample. Never
    // call DirectMedia::read and never request a missing block.
    pub(super) fn cached_sample(
        &self,
        part: &Part,
        cache: &RangeCache,
    ) -> Result<Vec<u8>, DirectError> {
        if !(1..=RAW_LIMIT).contains(&self.length) {
            return Err(BAD);
        }
        let relative = self.start.checked_sub(part.start).ok_or(BAD)?;
        let physical_span = part.physical_len.checked_sub(part.skip).ok_or(BAD)?;
        let stop = relative
            .checked_add(self.length as u64)
            .filter(|end| *end <= physical_span)
            .ok_or(BAD)?;
        if stop <= part.inspected.len() as u64 {
            return Ok(part.inspected[relative as usize..stop as usize].to_vec());
        }
        let end = self.start.checked_add(self.length as u64).ok_or(BAD)?;
        let mut cursor = self.start;
        let mut bytes = Vec::with_capacity(self.length);
        if relative < part.inspected.len() as u64 {
            let prefix_end = stop.min(part.inspected.len() as u64) as usize;
            bytes.extend_from_slice(&part.inspected[relative as usize..prefix_end]);
            cursor += bytes.len() as u64;
        }
        // A bounded AAC sample in one fragment crosses at most two virtual
        // 1MiB blocks. Missing either resident block = no source proof.
        for _ in 0..2 {
            let (block, data) = cache
                .iter()
                .find(|(start, data)| {
                    *start <= cursor
                        && start
                            .checked_add(data.len() as u64)
                            .is_some_and(|stop| cursor < stop)
                })
                .ok_or(DirectError::NotSeekable)?;
            let start = usize::try_from(cursor - *block).map_err(|_| BAD)?;
            let count = (data.len() - start).min(usize::try_from(end - cursor).map_err(|_| BAD)?);
            if count == 0 {
                return Err(BAD);
            }
            bytes.extend_from_slice(&data[start..start + count]);
            cursor += count as u64;
            if cursor == end {
                return Ok(bytes);
            }
        }
        Err(DirectError::NotSeekable)
    }
}

fn audio_budget(cancel: &AtomicBool, deadline: Instant) -> Result<(), DirectError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(DirectError::Superseded);
    }
    if Instant::now() >= deadline {
        return Err(DirectError::NotSeekable);
    }
    Ok(())
}
#[cfg(all(feature = "mpv", target_os = "macos"))]
mod decoder {
    use super::*;
    use std::ffi::{c_char, c_int, c_void};
    use std::ptr;
    // Public prefix of the exact pinned AVBufferRef. Never allocate this
    // library-owned type, depend on its total size or read PCM data.
    #[repr(C)]
    struct BufferRefPrefix {
        buffer: *mut c_void,
        data: *mut u8,
        size: usize,
    }
    type Opaque = *mut c_void;
    type FreeOpaque = unsafe extern "C" fn(*mut Opaque);
    struct Fns {
        context_free: FreeOpaque,
        packet_free: FreeOpaque,
        frame_free: FreeOpaque,
        free: unsafe extern "C" fn(Opaque),
    }
    struct Owned<'a> {
        f: &'a Fns,
        context: Opaque,
        packet: Opaque,
        frame: Opaque,
        unowned: Opaque,
        #[cfg(test)]
        packet_owns_raw: bool,
    }
    impl Drop for Owned<'_> {
        fn drop(&mut self) {
            #[cfg(test)]
            let acquired = (
                !self.context.is_null(),
                !self.packet.is_null(),
                !self.frame.is_null(),
                !self.unowned.is_null(),
            );
            unsafe {
                if !self.unowned.is_null() {
                    (self.f.free)(self.unowned);
                    self.unowned = ptr::null_mut();
                }
                if !self.packet.is_null() {
                    (self.f.packet_free)(&mut self.packet);
                }
                if !self.frame.is_null() {
                    (self.f.frame_free)(&mut self.frame);
                }
                if !self.context.is_null() {
                    (self.f.context_free)(&mut self.context);
                }
            }
            #[cfg(test)]
            eprintln!("W2 isolated AAC cleanup: context={} packet={} frame={} raw_in_packet={} raw_unowned={} all_freed={}",acquired.0,acquired.1,acquired.2,self.packet_owns_raw,acquired.3,self.context.is_null()&&self.packet.is_null()&&self.frame.is_null()&&self.unowned.is_null());
        }
    }
    pub(super) fn prove(
        pin: &RuntimePin,
        expected: u32,
        au: &[u8],
        cancel: &AtomicBool,
        deadline: Instant,
    ) -> Result<(), DirectError> {
        let fail = DirectError::Unsupported;
        audio_budget(cancel, deadline)?;
        if !(8..=8191).contains(&au.len()) {
            return Err(fail);
        }
        let codec = unsafe { libloading::Library::new(pin.directory.join("libavcodec.62.dylib")) }
            .map_err(|_| fail)?;
        let util = unsafe { libloading::Library::new(pin.directory.join("libavutil.60.dylib")) }
            .map_err(|_| fail)?;
        macro_rules! symbol {
            ($lib:expr,$which:literal,$name:literal,$t:ty) => {{
                let f = unsafe {
                    *$lib
                        .get::<$t>(concat!($name, "\0").as_bytes())
                        .map_err(|_| fail)?
                };
                pin.matches_symbol(f as *const c_void, $which)?;
                f
            }};
        }
        let vc = symbol!(
            codec,
            "libavcodec.62.dylib",
            "avcodec_version",
            unsafe extern "C" fn() -> u32
        );
        let vu = symbol!(
            util,
            "libavutil.60.dylib",
            "avutil_version",
            unsafe extern "C" fn() -> u32
        );
        if unsafe { vc() } != ((62u32 << 16) | (28 << 8) | 100)
            || unsafe { vu() } != ((60u32 << 16) | (26 << 8) | 100)
        {
            return Err(fail);
        }
        let find = symbol!(
            codec,
            "libavcodec.62.dylib",
            "avcodec_find_decoder_by_name",
            unsafe extern "C" fn(*const c_char) -> Opaque
        );
        let alloc_context = symbol!(
            codec,
            "libavcodec.62.dylib",
            "avcodec_alloc_context3",
            unsafe extern "C" fn(Opaque) -> Opaque
        );
        let open = symbol!(
            codec,
            "libavcodec.62.dylib",
            "avcodec_open2",
            unsafe extern "C" fn(Opaque, Opaque, *mut Opaque) -> c_int
        );
        let alloc_packet = symbol!(
            codec,
            "libavcodec.62.dylib",
            "av_packet_alloc",
            unsafe extern "C" fn() -> Opaque
        );
        let from_data = symbol!(
            codec,
            "libavcodec.62.dylib",
            "av_packet_from_data",
            unsafe extern "C" fn(Opaque, *mut u8, c_int) -> c_int
        );
        let send = symbol!(
            codec,
            "libavcodec.62.dylib",
            "avcodec_send_packet",
            unsafe extern "C" fn(Opaque, Opaque) -> c_int
        );
        let receive = symbol!(
            codec,
            "libavcodec.62.dylib",
            "avcodec_receive_frame",
            unsafe extern "C" fn(Opaque, Opaque) -> c_int
        );
        let alloc_frame = symbol!(
            util,
            "libavutil.60.dylib",
            "av_frame_alloc",
            unsafe extern "C" fn() -> Opaque
        );
        let buffer = symbol!(
            util,
            "libavutil.60.dylib",
            "av_frame_get_plane_buffer",
            unsafe extern "C" fn(Opaque, c_int) -> *const BufferRefPrefix
        );
        let mallocz = symbol!(
            util,
            "libavutil.60.dylib",
            "av_mallocz",
            unsafe extern "C" fn(usize) -> Opaque
        );
        let set = symbol!(
            util,
            "libavutil.60.dylib",
            "av_opt_set_int",
            unsafe extern "C" fn(Opaque, *const c_char, i64, c_int) -> c_int
        );
        let get = symbol!(
            util,
            "libavutil.60.dylib",
            "av_opt_get_int",
            unsafe extern "C" fn(Opaque, *const c_char, c_int, *mut i64) -> c_int
        );
        let f = Fns {
            context_free: symbol!(
                codec,
                "libavcodec.62.dylib",
                "avcodec_free_context",
                FreeOpaque
            ),
            packet_free: symbol!(codec, "libavcodec.62.dylib", "av_packet_free", FreeOpaque),
            frame_free: symbol!(util, "libavutil.60.dylib", "av_frame_free", FreeOpaque),
            free: symbol!(
                util,
                "libavutil.60.dylib",
                "av_free",
                unsafe extern "C" fn(Opaque)
            ),
        };
        audio_budget(cancel, deadline)?;
        let decoder = unsafe { find(c"aac".as_ptr()) };
        if decoder.is_null() {
            return Err(fail);
        }
        let mut owned = Owned {
            f: &f,
            context: ptr::null_mut(),
            packet: ptr::null_mut(),
            frame: ptr::null_mut(),
            unowned: ptr::null_mut(),
            #[cfg(test)]
            packet_owns_raw: false,
        };
        owned.context = unsafe { alloc_context(decoder) };
        // Per-context only: one worker and explicit strict decode-error
        // abort (AV_EF_EXPLODE=8). No change to the room's libmpv settings.
        if owned.context.is_null()
            || unsafe { set(owned.context, c"threads".as_ptr(), 1, 0) } != 0
            || unsafe { set(owned.context, c"err_detect".as_ptr(), 8, 0) } != 0
            || unsafe { open(owned.context, decoder, ptr::null_mut()) } != 0
        {
            return Err(fail);
        }
        owned.packet = unsafe { alloc_packet() };
        owned.frame = unsafe { alloc_frame() };
        if owned.packet.is_null() || owned.frame.is_null() {
            return Err(fail);
        }
        owned.unowned = unsafe { mallocz(au.len() + 64) };
        if owned.unowned.is_null() {
            return Err(fail);
        }
        unsafe {
            ptr::copy_nonoverlapping(au.as_ptr(), owned.unowned.cast::<u8>(), au.len());
        }
        if unsafe { from_data(owned.packet, owned.unowned.cast::<u8>(), au.len() as c_int) } != 0 {
            return Err(fail);
        }
        // Ownership moved to the native packet only on successful transfer.
        owned.unowned = ptr::null_mut();
        #[cfg(test)]
        {
            owned.packet_owns_raw = true;
        }
        audio_budget(cancel, deadline)?;
        if unsafe { send(owned.context, owned.packet) } != 0 {
            return Err(fail);
        }
        audio_budget(cancel, deadline)?;
        if unsafe { receive(owned.context, owned.frame) } != 0 {
            return Err(fail);
        }
        audio_budget(cancel, deadline)?;
        let plane = unsafe { buffer(owned.frame, 0) };
        if plane.is_null() {
            return Err(fail);
        }
        let backing = unsafe { ptr::addr_of!((*plane).buffer).read() };
        let data = unsafe { ptr::addr_of!((*plane).data).read() };
        let bytes = unsafe { ptr::addr_of!((*plane).size).read() };
        let mut rate = 0i64;
        if backing.is_null()
            || data.is_null()
            || !(1..=1024 * 1024).contains(&bytes)
            || unsafe { get(owned.context, c"ar".as_ptr(), 0, &mut rate) } != 0
            || rate != i64::from(expected)
        {
            return Err(fail);
        }
        #[cfg(test)]
        eprintln!("W2 v7 actual selected cached isolated AAC: actual_rate={rate} pcm_buffer_bytes={bytes} no_room_play=true no_audio_output=true");
        Ok(())
    }
}

#[cfg(all(test, feature = "mpv", target_os = "macos"))]
mod tests {
    use super::*;
    #[test]
    fn w2_master_runtime_pin_actual_symbol_and_no_arbitrary_image() {
        let pin = RuntimePin::resolve().unwrap();
        let path = pin.verified_mpv_path().unwrap();
        let lib = unsafe { libloading::Library::new(path) }.unwrap();
        let create = unsafe {
            *lib.get::<unsafe extern "C" fn() -> *mut std::ffi::c_void>(b"mpv_create\0")
                .unwrap()
        };
        assert!(pin
            .matches_mpv_symbol(create as *const std::ffi::c_void)
            .is_ok());
        assert_eq!(
            pin.matches_mpv_symbol(std::ptr::null()),
            Err(DirectError::Unsupported)
        );
        let local =
            w2_master_runtime_pin_actual_symbol_and_no_arbitrary_image as *const std::ffi::c_void;
        assert_eq!(pin.matches_mpv_symbol(local), Err(DirectError::Unsupported));
        let wrong = RuntimePin {
            directory: pin.directory.join("not-a-pinned-runtime"),
        };
        assert_eq!(wrong.verify(), Err(DirectError::Unsupported));
    }
    #[test]
    fn w2_master_cached_span_only_exact_prefix_or_two_resident_blocks() {
        let pin = RuntimePin::resolve().unwrap();
        let config = AudioConfig {
            asc: [0x12, 0x08],
            rate: 44100,
        };
        let start = 100u64;
        let part = Part {
            url: Url::parse("https://owned.example/fragment.m4s").unwrap(),
            tag: "\"owned\"".into(),
            physical_len: 2 * BLOCK,
            skip: 0,
            start,
            inspected: vec![1, 2, 3, 4],
        };
        let a = MasterAudio {
            config,
            start: start + 1,
            length: 3,
            runtime: pin.clone(),
        };
        let empty = RangeCache::new();
        assert_eq!(a.cached_sample(&part, &empty), Ok(vec![2, 3, 4]));
        let partial = MasterAudio {
            config,
            start: start + 2,
            length: 4,
            runtime: pin.clone(),
        };
        let mut cache = RangeCache::new();
        cache.push_back((start, Arc::from([1u8, 2, 3, 4, 5, 6])));
        assert_eq!(partial.cached_sample(&part, &cache), Ok(vec![3, 4, 5, 6]));
        let edge = MasterAudio {
            config,
            start: start + BLOCK - 2,
            length: 4,
            runtime: pin,
        };
        let mut blocks = RangeCache::new();
        let mut left = vec![0u8; BLOCK as usize];
        left[BLOCK as usize - 2..].copy_from_slice(&[7, 8]);
        blocks.push_back((start, left.into()));
        assert_eq!(
            edge.cached_sample(&part, &blocks),
            Err(DirectError::NotSeekable)
        );
        blocks.push_back((start + BLOCK, Arc::from([9u8, 10])));
        assert_eq!(edge.cached_sample(&part, &blocks), Ok(vec![7, 8, 9, 10]));
    }
}
