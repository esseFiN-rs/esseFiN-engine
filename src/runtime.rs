//! The one async runtime that every service works on.

use std::sync::OnceLock;

use tokio::runtime::{Builder, Handle, Runtime};

/// The engine's runtime. It starts the first time something asks for it.
pub fn handle() -> &'static Handle {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            Builder::new_multi_thread()
                .worker_threads(4)
                .thread_name("essefin")
                .enable_all()
                .build()
                .expect("the system gives the engine its threads")
        })
        .handle()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_runtime_for_everything() {
        let a = handle().block_on(async { Handle::current().id() });
        let b = std::thread::spawn(|| handle().block_on(async { Handle::current().id() })).join().unwrap();
        assert_eq!(a, b);
    }
}
