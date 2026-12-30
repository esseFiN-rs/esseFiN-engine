//! The menu of an item (ITEM-081…ITEM-113, KUR-030…).

use jellyfin_api::Client;

/// Whether the user may change a playlist. The server says "not found" to those who only see it.
pub async fn playlist_right(client: &Client, playlist: &str, user: &str) -> bool {
    match client.get_playlist_user(playlist, user).await {
        Ok(right) => right.can_edit == Some(true),
        Err(e) => {
            log::debug!("no right to change the playlist: {e}");
            false
        }
    }
}
