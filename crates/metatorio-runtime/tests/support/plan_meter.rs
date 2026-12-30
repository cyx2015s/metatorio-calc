//! One ignored test per fresh process. Capture all Rust workers, not just
//! the thread running libtest. Leave the atomics off in the timing runs.
use serde::Serialize;
use std::time::Duration;
#[path = "../../../../tests/support/heap.rs"]
mod heap;
use heap::RustHeap;

#[derive(Serialize)]
struct Process {
    rss_bytes: usize,
    // Kernel high-water mark since process creation, NOT an interval peak.
    peak_rss_bytes: usize,
    private_commit_bytes: Option<usize>,
}

#[cfg(windows)]
fn process() -> Process {
    // PROCESS_MEMORY_COUNTERS_EX. Keep the probe out of the business crates.
    #[repr(C)]
    #[derive(Default)]
    struct Counters {
        size: u32,
        faults: u32,
        peak_rss: usize,
        rss: usize,
        quota: [usize; 4],
        page_file: usize,
        peak_page_file: usize,
        private_usage: usize,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut std::ffi::c_void;
        fn K32GetProcessMemoryInfo(
            process: *mut std::ffi::c_void,
            counters: *mut Counters,
            size: u32,
        ) -> i32;
    }
    let size = std::mem::size_of::<Counters>() as u32;
    let mut counters = Counters {
        size,
        ..Default::default()
    };
    // SAFETY: a pseudo-handle for this process and a valid writable EX buffer.
    assert_ne!(
        unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, size) },
        0
    );
    Process {
        rss_bytes: counters.rss,
        peak_rss_bytes: counters.peak_rss,
        private_commit_bytes: Some(counters.private_usage),
    }
}

#[cfg(target_os = "linux")]
fn process() -> Process {
    use std::io::Read;
    let mut buf = [0; 8192];
    let n = std::fs::File::open("/proc/self/status")
        .unwrap()
        .read(&mut buf)
        .unwrap();
    let kb = |key| {
        buf[..n]
            .split(|&c| c == b'\n')
            .find_map(|line| {
                let rest = line.strip_prefix(key)?;
                std::str::from_utf8(rest)
                    .ok()?
                    .split_whitespace()
                    .next()?
                    .parse::<usize>()
                    .ok()
            })
            .unwrap()
    };
    Process {
        rss_bytes: kb(&b"VmRSS:"[..]) * 1024,
        peak_rss_bytes: kb(&b"VmHWM:"[..]) * 1024,
        private_commit_bytes: None,
    }
}

#[derive(Serialize)]
pub struct Stage {
    pub name: &'static str,
    pub ns: u64,
    process: Process,
    rust: Option<RustHeap>,
}

pub fn start(count: bool, limit: usize) {
    // A guard for accidental full enumeration of an unusually large file.
    // This is sampled, not a hard OS quota. The driver owns the child.
    std::thread::spawn(move || {
        loop {
            let p = process();
            if p.rss_bytes.max(p.private_commit_bytes.unwrap_or(0)) > limit {
                eprintln!("plan_cost: process exceeded memory guard of {limit} bytes");
                std::process::exit(2);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    });
    heap::enable(count);
}

pub fn measure<T>(stages: &mut Vec<Stage>, name: &'static str, f: impl FnOnce() -> T) -> T {
    let (value, elapsed, rust) = heap::measure(f);
    let ns = elapsed.as_nanos() as u64;
    stages.push(Stage {
        name,
        ns,
        rust,
        process: process(),
    });
    value
}
