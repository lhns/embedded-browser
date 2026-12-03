//! Runs the device measurement suite on the host: `cargo run --release -p embedded-browser-js
//! --features bench --example bench`.

use embedded_browser_js::bench::{self, BenchConfig};

fn main() {
    // WASI has no threads; its stack is set at link time.
    #[cfg(target_os = "wasi")]
    let ok = bench::run(&BenchConfig::default(), &mut |l| println!("{l}"));
    // Deep recursion in the parser needs more than the default main-thread stack on Windows.
    #[cfg(not(target_os = "wasi"))]
    let ok = std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(|| bench::run(&BenchConfig::default(), &mut |l| println!("{l}")))
        .expect("thread")
        .join()
        .expect("bench thread panicked");
    std::process::exit(if ok { 0 } else { 1 });
}
