//! The bounded, persistent operator pool shared by independent-frame kernels.

use rayon::{ThreadPool, ThreadPoolBuilder};
use std::sync::OnceLock;

// 手机 SoC（如麒麟 985）是 4 大核 + 4 小核：开 8 个线程会有一半任务落到
// 小核上，反而拖慢整块推进，同时把内存峰值抬上去。上限压到 4。
const MAX_THREADS: usize = 4;

static POOL: OnceLock<Result<ThreadPool, String>> = OnceLock::new();

pub(super) fn pool() -> Result<&'static ThreadPool, String> {
    POOL.get_or_init(|| {
        let threads = std::thread::available_parallelism()
            .map_err(|error| format!("Cannot determine synthesis concurrency: {error}"))?
            .get()
            .min(MAX_THREADS);
        ThreadPoolBuilder::new()
            .num_threads(threads)
            .thread_name(|index| format!("synthesis-compute-{index}"))
            .build()
            .map_err(|error| format!("Cannot prepare synthesis compute pool: {error}"))
    })
    .as_ref()
    .map_err(Clone::clone)
}
