//! Lenient deserializers used by the generated models.

use std::collections::HashMap;
use std::hash::Hash;

use serde::{Deserialize, Deserializer};

/// `Option<HashMap<K, V>>` that drops entries whose value is JSON `null` (servers send e.g.
/// `"CustomPrefs": {"tvhome": null}` even though the schema says string values).
pub fn opt_map_skip_nulls<'de, D, K, V>(d: D) -> Result<Option<HashMap<K, V>>, D::Error>
where
    D: Deserializer<'de>,
    K: Deserialize<'de> + Eq + Hash,
    V: Deserialize<'de>,
{
    let m: Option<HashMap<K, Option<V>>> = Option::deserialize(d)?;
    Ok(m.map(|m| m.into_iter().filter_map(|(k, v)| v.map(|v| (k, v))).collect()))
}
