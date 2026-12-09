use tokio::sync::watch;

/// Exit code of the supervisor after a `Restart=halt` request.
pub const HALT_EXIT_CODE: i32 = 9;

/// Requests the process to shut down with a specific exit code.
///
/// The orchestration layer must not exit the process itself: `std::process::exit`
/// would skip the graceful stop of every other service. It only raises this
/// signal; `main` then performs the regular shutdown and exits with the code.
#[derive(Clone, Default)]
pub struct ShutdownSignal {
    tx: watch::Sender<Option<i32>>,
}

/// Receives shutdown requests.
pub struct ShutdownHandle {
    rx: watch::Receiver<Option<i32>>,
}

impl ShutdownSignal {
    pub fn subscribe(&self) -> ShutdownHandle {
        ShutdownHandle {
            rx: self.tx.subscribe(),
        }
    }

    /// Exit code of a pending shutdown request, if any.
    pub fn requested_code(&self) -> Option<i32> {
        *self.tx.borrow()
    }

    /// Requests shutdown with `exit_code`. The first request wins.
    pub fn request(&self, exit_code: i32) {
        self.tx.send_if_modified(|current| {
            if current.is_some() {
                false
            } else {
                *current = Some(exit_code);
                true
            }
        });
    }
}

impl ShutdownHandle {
    /// Resolves once a shutdown has been requested and returns the exit code.
    pub async fn wait(mut self) -> i32 {
        loop {
            if let Some(code) = *self.rx.borrow_and_update() {
                return code;
            }
            if self.rx.changed().await.is_err() {
                // Sender dropped without a request: treat as a normal shutdown.
                return 0;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn wait_returns_requested_exit_code() {
        let signal = ShutdownSignal::default();
        let handle = signal.subscribe();
        signal.request(HALT_EXIT_CODE);
        assert_eq!(handle.wait().await, HALT_EXIT_CODE);
    }

    #[tokio::test]
    async fn first_request_wins() {
        let signal = ShutdownSignal::default();
        let handle = signal.subscribe();
        signal.request(9);
        signal.request(1);
        assert_eq!(handle.wait().await, 9);
    }

    #[tokio::test]
    async fn a_subscriber_created_after_the_request_sees_it() {
        let signal = ShutdownSignal::default();
        signal.request(7);
        assert_eq!(signal.subscribe().wait().await, 7);
    }
}
