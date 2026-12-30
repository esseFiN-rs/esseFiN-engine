//! Automatic bitrate detection (PLAY-033) and max-bitrate resolution (PLAY-032, PLAY-034), from
//! `utils/bitrateTest.ts` and `playbackmanager.js detectBitrate`.

use std::time::{Duration, Instant};

use jellyfin_api::Client;

use super::stream::{BITRATE_STAGES, bitrate_from_measurement};

/// Detection results are reused for an hour.
pub const CACHE_FOR: Duration = Duration::from_secs(3600);
const TIMEOUT: Duration = Duration::from_secs(5);

/// One cached result per server URL; the mutex is held while measuring, so concurrent callers share
/// the pending detection.
static CACHE: tokio::sync::Mutex<Vec<(String, Instant, i64)>> = tokio::sync::Mutex::const_new(Vec::new());

/// The last raw measurement (bits per second) and when it was taken (playback info).
static LAST: std::sync::Mutex<Option<(f64, Instant)>> = std::sync::Mutex::new(None);

/// The last raw bitrate measurement and its time, before normalisation.
pub fn last_measurement() -> Option<(f64, Instant)> {
    LAST.lock().ok().and_then(|g| *g)
}

/// Run the staged download test. `force` ignores the cache (Quality menu "Auto").
pub async fn detect(api: &Client, in_network: bool, force: bool) -> Option<i64> {
    let key = api.base_url().map(|u| u.to_string()).unwrap_or_default();
    let mut cache = CACHE.lock().await;
    if !force {
        if let Some((_, at, v)) = cache.iter().find(|(k, _, _)| *k == key) {
            if at.elapsed() < CACHE_FOR {
                return Some(*v);
            }
        }
    }
    let mut result = None;
    for (bytes, min_to_continue) in BITRATE_STAGES {
        match measure(api, *bytes).await {
            Some(bps) => {
                result = Some(bps);
                if let Ok(mut g) = LAST.lock() {
                    *g = Some((bps, Instant::now()));
                }
                if !continue_after(bps, *min_to_continue) {
                    break;
                }
            }
            None => break,
        }
    }
    let r = match result {
        Some(bps) => bitrate_from_measurement(bps, in_network),
        // Every stage failed: the last detected value (any age), else 0 (LAN: 140 Mbps)
        // (`normalizeReturnBitrate(0)`, AUTH-114).
        None => match fallback_bitrate(cache.iter().find(|(k, _, _)| *k == key).map(|(_, _, v)| *v), in_network) {
            Some(v) => v,
            None => return None,
        },
    };
    cache.retain(|(k, _, _)| *k != key);
    cache.push((key, Instant::now(), r));
    log::info!("bitrate detection: {r} bps");
    Some(r)
}

/// Result when no stage could be measured: the last detected value, else the LAN floor on the
/// local network, else nothing (the caller keeps its configured bitrate).
pub fn fallback_bitrate(last: Option<i64>, in_network: bool) -> Option<i64> {
    match last {
        Some(v) if in_network => Some(v.max(140_000_000)),
        Some(v) => Some(v),
        None if in_network => Some(bitrate_from_measurement(0.0, true)),
        None => None,
    }
}

/// Whether the next (bigger) stage runs: only when this one was at least `min` bps.
pub fn continue_after(measured_bps: f64, min: f64) -> bool {
    measured_bps >= min
}

/// bits per second for `bytes` received in `secs`.
pub fn rate(bytes: usize, secs: f64) -> f64 {
    if secs <= 0.0 { f64::from(i32::MAX) } else { bytes as f64 * 8.0 / secs }
}

async fn measure(api: &Client, size: i64) -> Option<f64> {
    // `GET /Playback/BitrateTest?Size=` with the Authorization header (not the ApiKey query).
    let url = api.url("/Playback/BitrateTest", &[("Size", size.to_string())]);
    let start = Instant::now();
    let fut = async {
        let resp = api
            .http()
            .get(&url)
            .header("Authorization", api.auth_header())
            .header("Cache-Control", "no-cache, no-store")
            .send()
            .await
            .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        resp.bytes().await.ok().map(|b| b.len())
    };
    let n = tokio::time::timeout(TIMEOUT, fut).await.ok()??;
    Some(rate(n, start.elapsed().as_secs_f64()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_detection_falls_back() {
        assert_eq!(fallback_bitrate(Some(8_000_000), false), Some(8_000_000));
        assert_eq!(fallback_bitrate(Some(8_000_000), true), Some(140_000_000));
        assert_eq!(fallback_bitrate(None, true), Some(140_000_000));
        assert_eq!(fallback_bitrate(None, false), None);
    }

    #[test]
    fn stage_rules() {
        assert!(!continue_after(400_000.0, BITRATE_STAGES[0].1));
        assert!(continue_after(600_000.0, BITRATE_STAGES[0].1));
        assert!(!continue_after(10_000_000.0, BITRATE_STAGES[1].1));
        assert_eq!(rate(1_000_000, 1.0), 8_000_000.0);
        assert_eq!(rate(1, 0.0), f64::from(i32::MAX));
    }
}
