//! A rolling count, independent of the account list and conversation logs.
//! Save only the time when a receiving client recorded the continuation.
use crate::runtime;
use anyhow::{Result, ensure};
use std::{io, path::Path};

const FILE: &str = ".handoffs";
const DAY: i64 = 24 * 3600;

fn recent(locks: &Path, now: i64) -> Result<Vec<i64>> {
    let bytes = match runtime::read_small(&locks.join(FILE), 2 * 1024 * 1024) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let mut times: Vec<i64> = serde_json::from_slice(&bytes)?;
    times.retain(|&t| t > now - DAY && t <= now);
    Ok(times)
}

pub fn count(locks: &Path) -> Option<usize> {
    Some(recent(locks, runtime::now() as i64).ok()?.len())
}

pub fn record(locks: &Path) -> Result<()> {
    let _lock = runtime::mutex(locks, ".handoffs.lock")?;
    let now = runtime::now() as i64;
    let mut times = recent(locks, now)?;
    ensure!(times.len() < 100_000, "Invalid handoff counter");
    times.push(now);
    runtime::write_private(&locks.join(FILE), serde_json::to_vec(&times)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rolling_day_ignores_old_and_future_times_and_preserves_parallel_updates() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        let now = runtime::now() as i64;
        runtime::write_private(
            &path.join(FILE),
            serde_json::to_vec(&[now - DAY, now - 50, now + 200]).unwrap(),
        )
        .unwrap();
        assert_eq!(recent(path, now).unwrap(), [now - 50]);
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| record(path).unwrap());
            }
        });
        assert_eq!(count(path), Some(9));
    }
}
