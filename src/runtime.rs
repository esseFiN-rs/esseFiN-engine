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

/// Over when the system asks the program to end (SIGTERM), or somebody does with Ctrl+C in its
/// terminal: then it can end as it does by itself. A second time ends it at once. Windows has
/// nothing like that, and there it never is.
pub fn asked_to_end() -> impl Future<Output = ()> + Send + 'static {
    let asked = handle().spawn(signal());
    async move {
        if !matches!(asked.await, Ok(Ok(()))) {
            std::future::pending().await
        }
    }
}

#[cfg(unix)]
async fn signal() -> std::io::Result<()> {
    use tokio::signal::unix::{SignalKind, signal};

    let (mut end, mut interrupt) = (signal(SignalKind::terminate())?, signal(SignalKind::interrupt())?);
    let mut next = async move || {
        tokio::select! {
            _ = end.recv() => SignalKind::terminate(),
            _ = interrupt.recv() => SignalKind::interrupt(),
        }
    };
    next().await;
    handle().spawn(async move {
        let again = next().await;
        std::process::exit(128 + again.as_raw_value());
    });
    Ok(())
}

#[cfg(not(unix))]
async fn signal() -> std::io::Result<()> {
    std::future::pending().await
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
