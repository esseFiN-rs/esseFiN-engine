//! Automatic bitrate detection (PLAY-033) and max-bitrate resolution (PLAY-032, PLAY-034), from
//! `utils/bitrateTest.ts` and `playbackmanager.js detectBitrate`.

use std::time::{Duration, Instant};

use jellyfin_api::Client;

use super::stream::{BITRATE_STAGES, bitrate_from_measurement};

/// Detection results are reused for an hour.
pub const CACHE_FOR: Duration = Duration::from_secs(3600);
const TIMEOUT: Duration = Duration::from_secs(5);

/// The last result of every server, by its address, and when it came. None: it is to be measured again.
static KNOWN: std::sync::Mutex<Vec<(String, Option<Instant>, i64)>> = std::sync::Mutex::new(Vec::new());
/// Held while measuring: who asks at the same time gets the same result.
static MEASURING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The last raw measurement (bits per second) and when it was taken (playback info).
static LAST: std::sync::Mutex<Option<(f64, Instant)>> = std::sync::Mutex::new(None);

/// The last raw bitrate measurement and its time, before normalisation.
pub fn last_measurement() -> Option<(f64, Instant)> {
    LAST.lock().ok().and_then(|g| *g)
}

fn key(api: &Client) -> String {
    api.base_url().map(|u| u.to_string()).unwrap_or_default()
}

/// The last result for this server, and when it came.
fn known(key: &str) -> Option<(Option<Instant>, i64)> {
    KNOWN.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(k, ..)| k == key).map(|(_, at, v)| (*at, *v))
}

fn is_over(at: Option<Instant>) -> bool {
    at.is_none_or(|at| at.elapsed() >= CACHE_FOR)
}

/// Whether the connection to this server should be measured (again).
pub fn is_old(api: &Client) -> bool {
    known(&key(api)).is_none_or(|(at, _)| is_over(at))
}

/// The last result counts on until there is another, but it is measured again.
pub fn make_old(api: &Client) {
    let key = key(api);
    KNOWN.lock().unwrap_or_else(|e| e.into_inner()).iter_mut().filter(|(k, ..)| *k == key).for_each(|(_, at, _)| *at = None);
}

/// What a start goes by without waiting: the last result, however old, and in the home network
/// that everything goes.
fn at_once(last: Option<i64>, in_network: bool) -> Option<i64> {
    fallback_bitrate(last, in_network)
}

/// The number for a start. It only waits when nobody ever measured the way to a server outside.
pub async fn for_start(api: &Client, in_network: bool) -> Option<i64> {
    match at_once(known(&key(api)).map(|(_, v)| v), in_network) {
        Some(v) => Some(v),
        None => detect(api, in_network, false).await,
    }
}

/// Run the staged download test. `force` ignores the last result (Quality menu "Auto").
pub async fn detect(api: &Client, in_network: bool, force: bool) -> Option<i64> {
    let key = key(api);
    let _one = MEASURING.lock().await;
    let last = known(&key);
    if !force
        && let Some((at, v)) = last
        && !is_over(at)
    {
        return Some(v);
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
        None => match fallback_bitrate(last.map(|(_, v)| v), in_network) {
            Some(v) => v,
            None => return None,
        },
    };
    {
        let mut all = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
        all.retain(|(k, ..)| *k != key);
        all.push((key, Some(Instant::now()), r));
    }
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
    fn a_start_waits_only_for_what_nobody_knows() {
        assert_eq!(at_once(Some(8_000_000), false), Some(8_000_000), "however old");
        assert_eq!(at_once(Some(8_000_000), true), Some(140_000_000));
        assert_eq!(at_once(None, true), Some(140_000_000), "at home everything goes");
        assert_eq!(at_once(None, false), None);
    }

    /// Also on a computer that has not run for an hour yet.
    #[test]
    fn a_result_can_be_made_old_and_still_counts() {
        let device = jellyfin_api::DeviceInfo { client: "t".into(), device: "t".into(), device_id: "t".into(), version: "0".into() };
        let api = Client::new(device).unwrap();
        api.set_base_url("http://made-old.test".parse().unwrap());
        KNOWN.lock().unwrap().push((key(&api), Some(Instant::now()), 5_000_000));
        assert!(!is_old(&api));
        make_old(&api);
        assert!(is_old(&api));
        assert_eq!(known(&key(&api)), Some((None, 5_000_000)));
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
