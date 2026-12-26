//! Minimal wrapper for the pinned libmpv client ABI's actual seekable-range
//! property. This controls only whether an owned HLS seek can keep the current
//! contiguous packet range; it is never an identity or readiness observation.
use super::{MpvFns, MpvHandle};
use std::{
    ffi::{c_char, c_int, c_void, CStr},
    slice,
};

const FORMAT_NODE: u64 = 6;
const FORMAT_DOUBLE: c_int = 5;
const FORMAT_ARRAY: c_int = 7;
const FORMAT_MAP: c_int = 8;
const MAX_ENTRIES: usize = 64;

// mpv v0.41.0 include/mpv/client.h, mpv_node/mpv_node_list. Use only
// the union member identified by the actual format. All allocation/free
// ownership remains with our current trusted libmpv instance's client API.
#[repr(C)]
pub(super) struct Node {
    data: NodeData,
    format: c_int,
}
#[repr(C)]
union NodeData {
    integer: i64,
    double: f64,
    list: *mut NodeList,
}
#[repr(C)]
struct NodeList {
    num: c_int,
    values: *mut Node,
    keys: *mut *mut c_char,
}
struct OwnedNode {
    node: Node,
    free: unsafe extern "C" fn(*mut Node),
}
impl Drop for OwnedNode {
    fn drop(&mut self) {
        unsafe { (self.free)(&mut self.node) }
    }
}

unsafe fn list(node: &Node, format: c_int) -> Option<(&NodeList, &[Node])> {
    if node.format != format {
        return None;
    }
    let list = node.data.list.as_ref()?;
    let n = usize::try_from(list.num)
        .ok()
        .filter(|n| *n <= MAX_ENTRIES)?;
    if n == 0 {
        return Some((list, &[]));
    }
    if list.values.is_null() {
        return None;
    }
    // The client.h contract guarantees that these n elements exist until
    // the same owned node is freed. The bound above limits our traversal.
    Some((list, slice::from_raw_parts(list.values, n)))
}

unsafe fn field<'a>(node: &'a Node, name: &[u8]) -> Option<&'a Node> {
    let (list, values) = list(node, FORMAT_MAP)?;
    if values.is_empty() || list.keys.is_null() {
        return None;
    }
    let keys = slice::from_raw_parts(list.keys, values.len());
    let mut found = None;
    for (&key, value) in keys.iter().zip(values) {
        if key.is_null() {
            return None;
        }
        if CStr::from_ptr(key).to_bytes() == name && found.replace(value).is_some() {
            return None;
        }
    }
    found
}

unsafe fn number(node: &Node) -> Option<f64> {
    if node.format != FORMAT_DOUBLE {
        return None;
    }
    let value = node.data.double;
    value.is_finite().then_some(value)
}

pub(super) fn seekable_ranges(handle: MpvHandle, fns: &MpvFns) -> Option<Vec<(f64, f64)>> {
    let free = fns.mpv_free_node_contents?;
    let mut result = Node {
        data: NodeData { integer: 0 },
        format: 0,
    };
    let status = unsafe {
        (fns.mpv_get_property)(
            handle,
            c"demuxer-cache-state".as_ptr(),
            FORMAT_NODE,
            (&mut result as *mut Node).cast::<c_void>(),
        )
    };
    if status < 0 {
        return None;
    }
    let result = OwnedNode { node: result, free };
    unsafe {
        let (_, values) = list(field(&result.node, b"seekable-ranges")?, FORMAT_ARRAY)?;
        let mut ranges = Vec::with_capacity(values.len());
        for value in values {
            let start = number(field(value, b"start")?)?;
            let end = number(field(value, b"end")?)?;
            if start > end {
                return None;
            }
            ranges.push((start, end));
        }
        Some(ranges)
    }
}

// Native pinned v0.41 cmd_loadfile returns the newly inserted playlist
// entry ID, with all allocation owned by libmpv. No extra core query after
// the same exact load command starts the replacement.
pub(super) fn loadfile_entry(
    handle: MpvHandle,
    fns: &MpvFns,
    args: &[*const c_char],
) -> Option<i64> {
    let command = fns.mpv_command_ret?;
    let free = fns.mpv_free_node_contents?;
    let mut result = Node {
        data: NodeData { integer: 0 },
        format: 0,
    };
    if unsafe { command(handle, args.as_ptr(), &mut result) } < 0 {
        return None;
    }
    let result = OwnedNode { node: result, free };
    unsafe {
        let value = field(&result.node, b"playlist_entry_id")?;
        if value.format != 4 {
            return None;
        }
        Some(value.data.integer).filter(|id| *id > 0)
    }
}

/// Only one unambiguous contiguous cached range proves a same-range seek.
/// Unavailable, malformed, overlapping target ranges and actual gaps all
/// request a fresh native demux range; no optimistic position or EOF claim.
pub(super) fn contiguous(ranges: Option<&[(f64, f64)]>, current: Option<f64>, target: f64) -> bool {
    let (Some(ranges), Some(current)) = (ranges, current) else {
        return false;
    };
    if !current.is_finite() || !target.is_finite() || ranges.len() > MAX_ENTRIES {
        return false;
    }
    if ranges
        .iter()
        .any(|(a, b)| !a.is_finite() || !b.is_finite() || a > b)
    {
        return false;
    }
    let mut containing = ranges.iter().filter(|(a, b)| *a <= target && target <= *b);
    let Some(&(a, b)) = containing.next() else {
        return false;
    };
    containing.next().is_none()
        && a <= current
        && current <= b
        && ranges
            .iter()
            .filter(|(start, end)| *start <= current && current <= *end)
            .count()
            == 1
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn w2_cache_range_preflight_never_guesses_across_gaps_or_ambiguous_ranges() {
        let ranges = [(0.0, 30.0), (100.0, 110.0)];
        assert!(contiguous(Some(&ranges), Some(10.0), 20.0));
        assert!(contiguous(Some(&ranges), Some(10.0), 0.0));
        assert!(!contiguous(Some(&ranges), Some(10.0), 105.0));
        assert!(!contiguous(Some(&ranges), Some(10.0), 35.0));
        assert!(!contiguous(
            Some(&[(0.0, 30.0), (20.0, 100.0)]),
            Some(10.0),
            25.0
        ));
        assert!(!contiguous(
            Some(&[(0.0, 30.0), (20.0, 100.0)]),
            Some(25.0),
            10.0
        ));
        assert!(!contiguous(Some(&[(0.0, f64::NAN)]), Some(10.0), 20.0));
        assert!(!contiguous(Some(&[(0.0, 30.0); 65]), Some(10.0), 20.0));
        assert!(!contiguous(Some(&[(30.0, 0.0)]), Some(10.0), 20.0));
        assert!(!contiguous(None, Some(10.0), 20.0));
        assert!(!contiguous(Some(&ranges), None, 20.0));
    }
}
