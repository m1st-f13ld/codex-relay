//! Codex checks the account again between Relay's probe and the first
//! turn. Only a specific failure of that check can restart the client.
use crate::runtime;
use std::{
    io::{self, Read, Write},
    os::fd::AsRawFd,
    process::ChildStderr,
    thread,
    time::{Duration, Instant},
};

const STARTUP: Duration = Duration::from_secs(60);
const MAX_DIAGNOSTIC: usize = 8192;

fn connection_error(output: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(output) else {
        return false;
    };
    let Some(line) = text.trim_end().lines().next_back() else {
        return false;
    };
    if line == "Error: account/read timed out in TUI" {
        return true;
    }
    let Some(error) = line.strip_prefix("Error: account/read failed: ") else {
        return false;
    };
    // Embedded and daemon clients can repeat the RPC name. The internal
    // error code on its own also covers permanent failures.
    let cause = error.trim_start_matches("account/read failed: ");
    let cause = cause.strip_suffix(" (code -32603)").unwrap_or(cause);
    matches!(
        cause,
        "workspace routing discovery failed"
            | "workspace routing discovery timed out"
            | "error sending request"
            | "request timed out"
            | "account/read timed out in TUI"
            | "connection reset by peer"
            | "connection refused"
            | "network is unreachable"
    ) || (cause.starts_with("error sending request for url (")
        && cause.ends_with(')')
        && !cause.contains(" (code "))
}

// Keep stdin and stdout on the original terminal. Forward stderr as bytes
// during the existing child wait, without a reader thread that a long-lived
// descendant could keep alive. Never persist output or inspect chat text.
pub(super) struct Diagnostics {
    pipe: Option<ChildStderr>,
    deadline: Instant,
    bytes: Option<Vec<u8>>,
}

impl Diagnostics {
    pub(super) fn new(pipe: Option<ChildStderr>) -> Self {
        Self {
            pipe,
            deadline: Instant::now() + STARTUP,
            bytes: Some(Vec::new()),
        }
    }

    pub(super) fn wait(&mut self, timeout: Duration) {
        if self.pipe.is_none() {
            thread::sleep(timeout);
        } else {
            if self.bytes.is_some() && Instant::now() >= self.deadline {
                self.bytes = None;
            }
            self.forward(timeout);
        }
    }

    fn forward(&mut self, timeout: Duration) -> bool {
        let Some(pipe) = &mut self.pipe else {
            return false;
        };
        match runtime::ready(pipe.as_raw_fd(), timeout) {
            Ok(false) => return false,
            Ok(true) => {}
            Err(_) => {
                self.bytes = None;
                return false;
            }
        }
        let mut buf = [0; 8192];
        let len = match pipe.read(&mut buf) {
            Ok(0) => {
                self.pipe = None;
                return false;
            }
            Ok(n) => n,
            Err(_) => {
                self.bytes = None;
                return false;
            }
        };
        let _ = io::stderr().write_all(&buf[..len]);
        if let Some(bytes) = &mut self.bytes {
            if bytes.len() + len <= MAX_DIAGNOSTIC {
                bytes.extend_from_slice(&buf[..len]);
            } else {
                self.bytes = None;
            }
        }
        true
    }

    pub(super) fn finish(mut self) -> bool {
        // Drain bytes already buffered when the child exited. Do not wait
        // for EOF if another process inherited the descriptor.
        for _ in 0..128 {
            if !self.forward(Duration::ZERO) {
                return Instant::now() < self.deadline
                    && self.bytes.as_deref().is_some_and(connection_error);
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_final_network_error_on_the_account_handshake_is_retryable() {
        for error in [
            "Warning: deprecated config\r\nError: account/read failed: account/read failed: workspace routing discovery failed (code -32603)\r\n",
            "Error: account/read failed: workspace routing discovery timed out",
            "Error: account/read failed: account/read failed: workspace routing discovery timed out (code -32603)\n",
            "Error: account/read failed: workspace routing discovery failed",
            "Error: account/read failed: account/read failed: account/read failed: workspace routing discovery failed (code -32603)",
            "Error: account/read timed out in TUI",
            "Error: account/read failed: request timed out (code -32603)\n",
            "Error: account/read failed: error sending request for url (https://example.org) (code -32603)",
        ] {
            assert!(connection_error(error.as_bytes()), "{error}");
        }
        for error in [
            "Error: workspace routing discovery failed",
            "Error: account/read failed: invalid login (code -32603)",
            "Error: account/read failed: workspace routing discovery failed (code -32600)",
            "Error: account/read failed: workspace routing discovery timed out (code -32600)",
            "Error: thread/resume failed: workspace routing discovery timed out (code -32603)",
            "Error: account/read failed: workspace routing discovery failed\nError: cancelled",
            "Error: thread/resume failed: workspace routing discovery failed (code -32603)",
            "Debug: Error: account/read failed: workspace routing discovery failed",
        ] {
            assert!(!connection_error(error.as_bytes()), "{error}");
        }
    }
}
