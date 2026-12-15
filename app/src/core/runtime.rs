//! The engine's async runtime.
//!
//! Production and the tests build the runtime through this one function, so the
//! configuration cannot drift apart. Issue #28: the runtime was built with only the timer
//! enabled; the first real TCP connect then panicked inside tokio ("IO is disabled") and the
//! panic hook ended the app. The unit tests never opened a socket, so they did not notice.

use tokio::runtime::{Builder, Runtime};

/// Builds the single-threaded runtime the engine (and every MQTT connection task) runs on,
/// with both the I/O driver (sockets) and the timer enabled.
pub fn engine_runtime() -> std::io::Result<Runtime> {
    Builder::new_current_thread().enable_all().build()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A real TCP connect on the production runtime: panics without the I/O driver.
    #[test]
    fn engine_runtime_can_open_sockets_and_sleep() {
        let rt = engine_runtime().unwrap();
        rt.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let accept = tokio::spawn(async move { listener.accept().await.map(|_| ()) });
            let stream = tokio::net::TcpStream::connect(addr).await.unwrap();
            drop(stream);
            accept.await.unwrap().unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        });
    }
}
