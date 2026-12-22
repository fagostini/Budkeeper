//! Shared by the `budkeeper` command and service and the `budkeeper-app` window.

pub mod daemon;
pub mod gaia;
pub mod presets;

use std::pin::pin;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use bluer::rfcomm::{Profile, ProfileHandle, Role, Stream};
use bluer::{Device, ErrorKind, Session, Uuid};
use futures::StreamExt;

const GAIA_SERVICE: Uuid = Uuid::from_u128(0xa2129ff3_081b_4c45_8afe_469d9c4842ec);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

// ponytail: uses the first connected match; add a --device option when someone has two.
async fn find_device(session: &Session) -> Result<Device> {
    let adapter = session
        .default_adapter()
        .await
        .context("no Bluetooth adapter")?;
    for address in adapter.device_addresses().await? {
        let device = adapter.device(address)?;
        let supported = device
            .uuids()
            .await?
            .is_some_and(|u| u.contains(&GAIA_SERVICE));
        if supported && device.is_connected().await? {
            return Ok(device);
        }
    }
    bail!("no connected Sennheiser headphones found; connect them in Bluetooth settings first")
}

/// BlueZ looks up the service's channel itself. Never guess channels: on some
/// models a wrong one reportedly powers the headphones off.
async fn open(device: &Device, profiles: &mut ProfileHandle) -> Result<Stream> {
    // BlueZ is busy for a few seconds after the headphones connect. The caller's timeout ends this.
    let mut connect = pin!(async {
        loop {
            match device.connect_profile(&GAIA_SERVICE).await {
                Err(e) if e.kind == ErrorKind::InProgress => {
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
                result => return result,
            }
        }
    });
    let mut requested = false;
    loop {
        tokio::select! {
            result = &mut connect, if !requested => {
                result.context("could not open the control channel; is the phone app using it?")?;
                requested = true;
            }
            request = profiles.next() => {
                return Ok(request.context("Bluetooth service stopped")?.accept()?);
            }
        }
    }
}

pub struct Link {
    pub client: gaia::Client<Stream>,
    /// Dropping this makes BlueZ close the channel.
    _profile: ProfileHandle,
}

pub async fn connect(session: &Session) -> Result<Link> {
    let device = find_device(session).await?;
    let mut profile = session
        .register_profile(Profile {
            uuid: GAIA_SERVICE,
            role: Some(Role::Client),
            auto_connect: Some(false),
            ..Default::default()
        })
        .await?;
    let stream = tokio::time::timeout(CONNECT_TIMEOUT, open(&device, &mut profile))
        .await
        .context("timed out opening the control channel")??;
    Ok(Link {
        client: gaia::Client::new(stream),
        _profile: profile,
    })
}
