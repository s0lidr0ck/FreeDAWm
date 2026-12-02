//! A probe that tells whether the thread processing it flushes subnormal numbers to zero, built
//! only with the `test-plugins` feature (tests; never the app). It is not in the menu
//! ([`crate::plugins()`]); `plugin_info`/`create` find it by id.
//!
//! Each block it checks whether half the smallest normal `f32` (made at run time, so nothing
//! folds it) comes out as 0 (flush-to-zero on), counts the blocks run without it and the threads
//! it ran on ([`take_record`]), and fills its buffers with 1.0 (flushing) or 0.5 (not). The host
//! tests use it to prove each thread that runs plug-ins runs them under flush-to-zero.

use crate::{Category, Plugin, PluginInfo};
use std::collections::HashSet;
use std::sync::Mutex;
use std::thread::ThreadId;

/// (blocks processed, blocks processed without flush-to-zero, the threads that processed).
static RECORD: Mutex<(usize, usize, Option<HashSet<ThreadId>>)> = Mutex::new((0, 0, None));

/// What every probe processed since the last call: (blocks, blocks without flush-to-zero, how
/// many threads); the record starts again.
pub fn take_record() -> (usize, usize, usize) {
    let mut r = RECORD.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let out = (r.0, r.1, r.2.as_ref().map_or(0, HashSet::len));
    *r = (0, 0, None);
    out
}

pub static TEST_FTZ_INFO: PluginInfo = PluginInfo {
    id: "test_ftz",
    name: "Flush Probe",
    short_name: "FtzProbe",
    category: Category::Other,
    params: &[],
    is_instrument: false,
    audiosuite: false,
    sidechain: false,
    link: None,
    references: 0,
    midi_out: false,
};

/// See the module docs.
#[derive(Debug, Default)]
pub struct TestFtz;

/// Whether this thread flushes subnormal results to zero now.
pub fn flushing() -> bool {
    std::hint::black_box(f32::MIN_POSITIVE) / std::hint::black_box(2.0f32) == 0.0
}

impl Plugin for TestFtz {
    fn info(&self) -> &'static PluginInfo {
        &TEST_FTZ_INFO
    }
    fn prepare(&mut self, _sample_rate: f32, _max_block: usize, _channels: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, _id: &str, _value: f32) -> bool {
        false
    }
    fn param(&self, _id: &str) -> Option<f32> {
        None
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let on = flushing();
        {
            let mut r = RECORD.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            r.0 += 1;
            r.1 += usize::from(!on);
            r.2.get_or_insert_with(HashSet::new).insert(std::thread::current().id());
        }
        let v = if on { 1.0 } else { 0.5 };
        for c in io.iter_mut() {
            c.iter_mut().take(frames).for_each(|x| *x = v);
        }
    }
}
