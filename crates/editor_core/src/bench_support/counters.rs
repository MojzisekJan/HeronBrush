//! What a benchmark costs besides time: heap allocations, or CPU counters on Linux.
//! `HERON_BENCH_COUNT=allocations` or `HERON_BENCH_COUNT=cpu` turns one of them on. They are
//! separate because counting allocations adds instructions of its own.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering::Relaxed};
use std::sync::OnceLock;

/// The system allocator, counting while a benchmark asks for it. A benchmark binary
/// installs it with `#[global_allocator]`.
pub struct CountingAllocator;

static COUNTING: AtomicBool = AtomicBool::new(false);
static CALLS: AtomicU64 = AtomicU64::new(0);
static REQUESTED: AtomicU64 = AtomicU64::new(0);
/// Bytes allocated less bytes freed since counting started. Negative when the body frees
/// more than it allocates.
static LIVE: AtomicI64 = AtomicI64::new(0);
static PEAK: AtomicI64 = AtomicI64::new(0);

fn grew(size: usize, freed: usize) {
    CALLS.fetch_add(1, Relaxed);
    REQUESTED.fetch_add(size as u64, Relaxed);
    let change = size as i64 - freed as i64;
    PEAK.fetch_max(LIVE.fetch_add(change, Relaxed) + change, Relaxed);
}

// SAFETY: every call goes to `System` with its arguments unchanged. The counters are
// atomics, so counting never allocates.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if COUNTING.load(Relaxed) {
            grew(layout.size(), 0);
        }
        // SAFETY: the caller upholds `GlobalAlloc::alloc`.
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if COUNTING.load(Relaxed) {
            grew(layout.size(), 0);
        }
        // SAFETY: the caller upholds `GlobalAlloc::alloc_zeroed`.
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if COUNTING.load(Relaxed) {
            LIVE.fetch_sub(layout.size() as i64, Relaxed);
        }
        // SAFETY: `ptr` came from `System` through this allocator with this layout.
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if COUNTING.load(Relaxed) {
            grew(new_size, layout.size());
        }
        // SAFETY: `ptr` came from `System` through this allocator with this layout.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

/// What one run cost, in the order of [`Mode::columns`].
pub(super) type Counts = Vec<f64>;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Mode {
    Allocations,
    Cpu,
}

impl Mode {
    pub(super) fn current() -> Option<Self> {
        static MODE: OnceLock<Option<Mode>> = OnceLock::new();
        *MODE.get_or_init(|| match std::env::var("HERON_BENCH_COUNT").as_deref() {
            Ok("allocations") => Some(Self::Allocations),
            Ok("cpu") => Some(Self::Cpu),
            Ok(other) => panic!("HERON_BENCH_COUNT is allocations or cpu, not {other:?}"),
            Err(_) => None,
        })
    }

    pub(super) fn columns(self) -> &'static [&'static str] {
        match self {
            Self::Allocations => &["allocations", "requested KiB", "peak KiB"],
            Self::Cpu => &["M instr", "IPC", "branch miss %", "cache miss / 1k instr"],
        }
    }
}

/// Counts from its creation to [`Counting::stop`].
pub(super) struct Counting(Mode, [u64; EVENTS.len()]);

impl Counting {
    pub(super) fn start(mode: Mode) -> Self {
        match mode {
            Mode::Allocations => {
                for counter in [&CALLS, &REQUESTED] {
                    counter.store(0, Relaxed);
                }
                LIVE.store(0, Relaxed);
                PEAK.store(0, Relaxed);
                COUNTING.store(true, Relaxed);
                Self(mode, [0; EVENTS.len()])
            }
            Mode::Cpu => Self(mode, read_cpu()),
        }
    }

    pub(super) fn stop(self) -> Counts {
        match self.0 {
            Mode::Allocations => {
                COUNTING.store(false, Relaxed);
                vec![
                    CALLS.load(Relaxed) as f64,
                    REQUESTED.load(Relaxed) as f64 / 1024.0,
                    PEAK.load(Relaxed) as f64 / 1024.0,
                ]
            }
            Mode::Cpu => {
                let now = read_cpu();
                let of = |i: usize| (now[i] - self.1[i]) as f64;
                let [cycles, instructions, branches, branch_misses, cache_misses] =
                    std::array::from_fn(of);
                vec![
                    instructions / 1e6,
                    instructions / cycles.max(1.0),
                    100.0 * branch_misses / branches.max(1.0),
                    1000.0 * cache_misses / instructions.max(1.0),
                ]
            }
        }
    }
}

/// Opens the CPU counters. Threads started later are counted too, so this runs before the
/// benchmark starts its thread pool.
pub(super) fn prepare() {
    if Mode::current() == Some(Mode::Cpu) {
        read_cpu();
    }
}

/// `PERF_COUNT_HW_*`: cycles, instructions, branches, branch misses, cache misses (on AMD
/// Zen, requests of the core that miss L2, prefetches not included).
const EVENTS: [u64; 5] = [0, 1, 4, 5, 3];

#[cfg(target_os = "linux")]
fn read_cpu() -> [u64; EVENTS.len()] {
    use std::io::Read;
    use std::os::fd::FromRawFd;

    /// `struct perf_event_attr` as its first version had it, 64 bytes.
    #[repr(C)]
    struct Attr {
        kind: u32,
        size: u32,
        config: u64,
        sample_period: u64,
        sample_type: u64,
        read_format: u64,
        flags: u64,
        wakeup: u32,
        breakpoint_type: u32,
        breakpoint_address: u64,
    }
    const TIME_ENABLED_AND_RUNNING: u64 = 1 | 2;
    const INHERIT: u64 = 1 << 1;
    const EXCLUDE_KERNEL_AND_HYPERVISOR: u64 = 1 << 5 | 1 << 6;

    static FILES: OnceLock<[std::fs::File; EVENTS.len()]> = OnceLock::new();
    let files = FILES.get_or_init(|| {
        EVENTS.map(|config| {
            let attr = Attr {
                kind: 0,
                size: size_of::<Attr>() as u32,
                config,
                sample_period: 0,
                sample_type: 0,
                read_format: TIME_ENABLED_AND_RUNNING,
                flags: INHERIT | EXCLUDE_KERNEL_AND_HYPERVISOR,
                wakeup: 0,
                breakpoint_type: 0,
                breakpoint_address: 0,
            };
            // SAFETY: `attr` has the layout and the size it names and outlives the call.
            // The other arguments: this thread, any CPU, no group, no flags.
            let fd =
                unsafe { libc::syscall(libc::SYS_perf_event_open, &raw const attr, 0, -1, -1, 0) };
            assert!(
                fd >= 0,
                "cannot open the CPU counters: {}. kernel.perf_event_paranoid must be at most 2",
                std::io::Error::last_os_error()
            );
            // SAFETY: the call above just returned this descriptor, so nothing else owns it.
            unsafe { std::fs::File::from_raw_fd(fd as i32) }
        })
    });
    std::array::from_fn(|i| {
        let mut bytes = [0; 24];
        (&files[i]).read_exact(&mut bytes).unwrap();
        let field = |n: usize| u64::from_ne_bytes(bytes[n * 8..][..8].try_into().unwrap());
        assert!(
            field(1).abs_diff(field(2)) <= field(1) / 100,
            "the CPU counters were shared with another profiler"
        );
        field(0)
    })
}

#[cfg(not(target_os = "linux"))]
fn read_cpu() -> [u64; EVENTS.len()] {
    panic!("HERON_BENCH_COUNT=cpu works only on Linux");
}
