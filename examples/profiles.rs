//! ProfileManager demo: list, save, load, delete, download, active profile.
//!
//! Requires local client status for save/delete/upload. The client requests
//! it automatically during the connect handshake.
//!
//! Run:
//!   cargo run --example profiles

use openrgb_rs_helper::consts::server_flag;
use openrgb_rs_helper::session::{Client, Error, SessionConfig};

#[tokio::main]
async fn main() -> Result<(), Error> {
    let addr = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "127.0.0.1:6742".to_string());

    let client = Client::connect_with(SessionConfig {
        addr: addr.into(),
        ..Default::default()
    })
    .await?;

    let flags = client.server_flags().await;
    println!("server_flags = {flags:#x}");
    println!("local_client = {}", client.is_local_client().await);

    if flags & server_flag::SUPPORTS_PROFILEMANAGER == 0 {
        println!("server does not support ProfileManager — aborting");
        return Ok(());
    }

    let active = client.get_active_profile().await?;
    println!("active profile: {active:?}");

    let profiles = client.profile_list().await?;
    println!("profiles ({}):", profiles.len());
    for p in &profiles {
        println!("  - {p}");
    }

    if !client.is_local_client().await {
        println!("not a local client — save/delete/upload skipped");
        return Ok(());
    }

    let temp_name = format!("openrgb_rs_helper_demo_{}", std::process::id());
    println!("saving profile {temp_name:?}...");
    client.save_profile(&temp_name).await?;
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;

    let list = client.profile_list().await?;
    if !list.iter().any(|n| n == &temp_name) {
        println!("profile did not appear in list");
        return Ok(());
    }

    let json = client.download_profile(&temp_name).await?;
    println!("downloaded profile JSON: {} bytes", json.len());

    // upload_profile sends the JSON blob; name is inside the JSON itself.
    // Uncomment to test uploading the downloaded profile back:
    // client.upload_profile(&json).await?;

    println!("loading profile {temp_name:?}...");
    client.load_profile(&temp_name).await?;
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;

    println!("deleting profile {temp_name:?}...");
    client.delete_profile(&temp_name).await?;
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;

    client.clear_active_profile().await?;

    println!("done.");
    Ok(())
}
