//! Background service: keeps the headphones' control channel open and shares it
//! between the tray icon and D-Bus clients such as the command line.

use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result};
use bluer::Session;
use ksni::TrayMethods;
use ksni::menu::{CheckmarkItem, MenuItem, RadioGroup, RadioItem, StandardItem, SubMenu};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::{sleep, timeout};
use zbus::fdo;
use zbus::object_server::SignalEmitter;

use crate::gaia::{Client, NoiseMode, STRENGTHS, Status, WIND_LABELS};

pub const BUS_NAME: &str = "io.github.fagostini.Budkeeper.Daemon1";
const OBJECT_PATH: &str = "/io/github/fagostini/Budkeeper/Daemon1";
/// Catches missed notifications and battery levels that were unknown at first.
const REFRESH: Duration = Duration::from_secs(60);
// ponytail: polls for headphones; switch to BlueZ connection events if 5 s feels slow.
const RETRY: Duration = Duration::from_secs(5);
const TRANSPARENCY_STEPS: [u8; 5] = [0, 25, 50, 75, 100];

#[derive(Debug, PartialEq)]
enum Change {
    Anc(bool),
    Transparency(u8),
    TransparencyStrength(u8),
    Adaptive(bool),
    Wind(u8),
    NoiseMode(NoiseMode),
    Touch(bool),
    Eq(Vec<f32>),
}

struct Request {
    change: Change,
    reply: oneshot::Sender<Result<(), String>>,
}

struct Api {
    requests: mpsc::Sender<Request>,
    state: watch::Receiver<Option<Status>>,
}

impl Api {
    async fn send(&self, change: Change) -> fdo::Result<()> {
        let (reply, result) = oneshot::channel();
        let gone = |_| fdo::Error::Failed("service is stopping".into());
        self.requests
            .send(Request { change, reply })
            .await
            .map_err(|_| gone(()))?;
        result
            .await
            .map_err(|_| gone(()))?
            .map_err(fdo::Error::Failed)
    }
}

#[zbus::interface(
    name = "io.github.fagostini.Budkeeper.Daemon1",
    proxy(
        default_service = "io.github.fagostini.Budkeeper.Daemon1",
        default_path = "/io/github/fagostini/Budkeeper/Daemon1",
        gen_blocking = false
    )
)]
impl Api {
    /// Connected headphones; empty when there are none.
    fn devices(&self) -> Vec<Status> {
        self.state.borrow().iter().cloned().collect()
    }

    async fn set_anc(&self, on: bool) -> fdo::Result<()> {
        self.send(Change::Anc(on)).await
    }

    async fn set_transparency(&self, level: u8) -> fdo::Result<()> {
        self.send(Change::Transparency(level)).await
    }

    /// 1 to 100, for models that have it. Doesn't turn transparency on.
    async fn set_transparency_strength(&self, value: u8) -> fdo::Result<()> {
        self.send(Change::TransparencyStrength(value)).await
    }

    async fn set_adaptive(&self, on: bool) -> fdo::Result<()> {
        self.send(Change::Adaptive(on)).await
    }

    /// 0 off, 1 max, 2 automatic where the model has it.
    async fn set_wind(&self, value: u8) -> fdo::Result<()> {
        self.send(Change::Wind(value)).await
    }

    /// 0 noise cancelling, 1 anti-wind, 2 transparency, 3 off.
    async fn set_noise_mode(&self, mode: NoiseMode) -> fdo::Result<()> {
        self.send(Change::NoiseMode(mode)).await
    }

    async fn set_touch(&self, on: bool) -> fdo::Result<()> {
        self.send(Change::Touch(on)).await
    }

    /// One gain in dB per band, lowest band first.
    async fn set_eq(&self, gains: Vec<f32>) -> fdo::Result<()> {
        self.send(Change::Eq(gains)).await
    }

    #[zbus(signal)]
    async fn changed(emitter: &SignalEmitter<'_>, devices: Vec<Status>) -> zbus::Result<()>;
}

struct Tray {
    requests: mpsc::Sender<Request>,
    status: Option<Status>,
}

impl Tray {
    /// The menu updates once the headphones confirm; failures are logged by `serve`.
    fn send(&self, change: Change) {
        let (reply, _) = oneshot::channel();
        if self.requests.try_send(Request { change, reply }).is_err() {
            eprintln!("still busy with earlier changes; ignored a tray click");
        }
    }
}

impl ksni::Tray for Tray {
    fn id(&self) -> String {
        "budkeeper".into()
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        open_window();
    }

    fn title(&self) -> String {
        "Budkeeper".into()
    }

    fn icon_name(&self) -> String {
        "audio-headphones".into()
    }

    /// Desktops hide passive icons, so there is no icon without headphones.
    fn status(&self) -> ksni::Status {
        match self.status {
            Some(_) => ksni::Status::Active,
            None => ksni::Status::Passive,
        }
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        let (title, description) = match &self.status {
            Some(s) => (s.model.clone(), format!("Battery {}", s.battery_text())),
            None => ("No headphones connected".into(), String::new()),
        };
        ksni::ToolTip {
            title,
            description,
            ..Default::default()
        }
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let label = |label: String| {
            MenuItem::from(StandardItem {
                label,
                enabled: false,
                ..Default::default()
            })
        };
        let Some(s) = &self.status else {
            return vec![label("No headphones connected".into())];
        };
        let levels = RadioGroup {
            // No match, such as a level set elsewhere, selects nothing.
            selected: TRANSPARENCY_STEPS
                .iter()
                .position(|step| *step == s.transparency)
                .unwrap_or(usize::MAX),
            select: Box::new(|tray: &mut Self, i| {
                if let Some(level) = TRANSPARENCY_STEPS.get(i) {
                    tray.send(Change::Transparency(*level));
                }
            }),
            options: TRANSPARENCY_STEPS
                .iter()
                .map(|step| RadioItem {
                    label: format!("{step}%"),
                    ..Default::default()
                })
                .collect(),
        };
        let wind = RadioGroup {
            selected: s.wind.into(),
            select: Box::new(|tray: &mut Self, i| tray.send(Change::Wind(i as u8))),
            options: radio_items(&WIND_LABELS),
        };
        let strength = RadioGroup {
            selected: s.strength_index(),
            select: Box::new(|tray: &mut Self, i| {
                if let Some((_, value)) = STRENGTHS.get(i) {
                    tray.send(Change::TransparencyStrength(*value));
                }
            }),
            options: radio_items(&STRENGTHS.map(|(label, _)| label)),
        };
        let mode = s.noise_mode();
        let modes = RadioGroup {
            selected: NoiseMode::ALL
                .iter()
                .position(|m| *m == mode)
                .unwrap_or(usize::MAX),
            select: Box::new(|tray: &mut Self, i| {
                if let Some(mode) = NoiseMode::ALL.get(i) {
                    tray.send(Change::NoiseMode(*mode));
                }
            }),
            options: radio_items(&NoiseMode::ALL.map(NoiseMode::label)),
        };
        let mut menu = vec![
            label(s.model.clone()),
            label(format!("Battery {}", s.battery_text())),
            MenuItem::Separator,
        ];
        if s.has_noise_modes() {
            menu.push(modes.into());
            menu.push(MenuItem::Separator);
        }
        menu.extend([
            CheckmarkItem {
                label: "Noise cancelling".into(),
                visible: !s.has_noise_modes(),
                checked: s.anc,
                activate: Box::new(|tray: &mut Self| {
                    if let Some(on) = tray.status.as_ref().map(|s| s.anc) {
                        tray.send(Change::Anc(!on));
                    }
                }),
                ..Default::default()
            }
            .into(),
            CheckmarkItem {
                label: "Adaptive".into(),
                visible: s.has_adaptive,
                checked: s.adaptive,
                activate: Box::new(|tray: &mut Self| {
                    if let Some(on) = tray.status.as_ref().map(|s| s.adaptive) {
                        tray.send(Change::Adaptive(!on));
                    }
                }),
                ..Default::default()
            }
            .into(),
            SubMenu {
                label: format!("Transparency ({}%)", s.transparency),
                visible: s.transparency_levels,
                submenu: vec![levels.into()],
                ..Default::default()
            }
            .into(),
            SubMenu {
                label: "Transparency strength".into(),
                visible: s.has_transparency_strength,
                submenu: vec![strength.into()],
                ..Default::default()
            }
            .into(),
            SubMenu {
                label: "Anti-wind".into(),
                visible: !s.has_noise_modes(),
                submenu: vec![wind.into()],
                ..Default::default()
            }
            .into(),
            CheckmarkItem {
                label: "Touch controls".into(),
                visible: s.has_touch,
                checked: s.touch,
                activate: Box::new(|tray: &mut Self| {
                    if let Some(on) = tray.status.as_ref().map(|s| s.touch) {
                        tray.send(Change::Touch(!on));
                    }
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Open Budkeeper".into(),
                activate: Box::new(|_| open_window()),
                ..Default::default()
            }
            .into(),
        ]);
        menu
    }
}

fn radio_items(labels: &[&str]) -> Vec<RadioItem> {
    let item = |label: &&str| RadioItem {
        label: (*label).into(),
        ..Default::default()
    };
    labels.iter().map(item).collect()
}

/// Starts the window, or raises it if it is open. Tokio reaps the process when it exits.
fn open_window() {
    let result = std::env::current_exe()
        .and_then(|exe| tokio::process::Command::new(exe.with_file_name("budkeeper-app")).spawn());
    if let Err(e) = result {
        eprintln!("cannot open the window: {e}");
    }
}

/// Runs until the headphones disconnect or stop answering.
async fn serve<S: AsyncRead + AsyncWrite + Unpin>(
    client: &mut Client<S>,
    requests: &mut mpsc::Receiver<Request>,
    mut publish: impl AsyncFnMut(Option<Status>),
) -> Result<()> {
    client.subscribe().await?;
    let mut status = client.status().await?;
    publish(Some(status.clone())).await;
    loop {
        tokio::select! {
            Some(Request { change, reply }) = requests.recv() => {
                let result = match &change {
                    Change::Anc(on) => client.set_anc(*on).await,
                    Change::Transparency(level) => client.set_transparency(*level).await,
                    Change::TransparencyStrength(value) => {
                        client.set_transparency_strength(*value).await
                    }
                    Change::Adaptive(on) => client.set_adaptive(*on).await,
                    Change::Wind(value) => client.set_wind(*value).await,
                    Change::NoiseMode(mode) => client.set_noise_mode(*mode).await,
                    Change::Touch(on) => client.set_touch(*on).await,
                    Change::Eq(gains) => client.set_eq(gains).await,
                };
                let failed = result.is_err();
                if let Err(e) = &result {
                    eprintln!("{change:?} failed: {e:#}");
                } else {
                    // Confirmed by read-back, so no need to wait for a slow full read.
                    match change {
                        Change::Anc(on) => {
                            status.anc = on;
                            // The Momentum Sport turns transparency off with this.
                            status.transparency =
                                client.transparency(status.transparency_levels).await?;
                        }
                        Change::Adaptive(on) => {
                            status.adaptive = on;
                            if on {
                                status.transparency = 0;
                            }
                        }
                        Change::Wind(value) => status.wind = value,
                        // These can change several noise settings at once.
                        Change::Transparency(_)
                        | Change::TransparencyStrength(_)
                        | Change::NoiseMode(_) => client.update_noise(&mut status).await?,
                        Change::Touch(on) => status.touch = on,
                        Change::Eq(gains) => status.eq = gains,
                    }
                    publish(Some(status.clone())).await;
                }
                // After publishing, so the caller sees the new state. It may have gone away.
                let _ = reply.send(result.map_err(|e| format!("{e:#}")));
                if !failed {
                    continue;
                }
            }
            result = client.wait_for_change() => result?,
            () = sleep(REFRESH) => {}
        }
        let now = client.status().await?;
        if now != status {
            status = now;
            publish(Some(status.clone())).await;
        }
    }
}

/// Refuses requests for a while, since there are no headphones to send them to.
async fn idle(requests: &mut mpsc::Receiver<Request>) {
    let refuse = async {
        while let Some(request) = requests.recv().await {
            let _ = request.reply.send(Err("no headphones connected".into()));
        }
    };
    let _ = timeout(RETRY, refuse).await;
}

pub async fn run(session: &Session) -> Result<()> {
    let (requests_tx, mut requests) = mpsc::channel(8);
    let (state_tx, state) = watch::channel(None);
    let api = Api {
        requests: requests_tx.clone(),
        state,
    };
    let bus = zbus::connection::Builder::session()?
        .serve_at(OBJECT_PATH, api)?
        .name(BUS_NAME)?
        .build()
        .await
        .context("cannot start the service; is it already running?")?;
    let emitter = SignalEmitter::new(&bus, OBJECT_PATH)?;
    let tray = Tray {
        requests: requests_tx,
        status: None,
    }
    // At login the desktop's tray may start after us.
    .assume_sni_available(true)
    // Flatpak doesn't let apps own the tray's usual bus name; desktops accept icons without it.
    .disable_dbus_name(Path::new("/.flatpak-info").exists())
    .spawn()
    .await;
    // The window and command line work without a tray.
    let tray = match tray {
        Ok(tray) => Some(tray),
        Err(e) => {
            eprintln!("no tray icon: {e}");
            None
        }
    };
    let mut publish = async |status: Option<Status>| {
        state_tx.send_replace(status.clone());
        if let Some(tray) = &tray {
            tray.update(|tray| tray.status = status.clone()).await;
        }
        if let Err(e) = Api::changed(&emitter, status.into_iter().collect()).await {
            eprintln!("cannot announce a change: {e}");
        }
    };

    let mut last_error = String::new();
    loop {
        let result = match crate::connect(session).await {
            Ok(mut link) => {
                last_error.clear();
                let result = serve(&mut link.client, &mut requests, &mut publish).await;
                publish(None).await;
                result
            }
            Err(e) => Err(e),
        };
        if let Err(e) = result {
            let error = format!("{e:#}");
            // Without headphones this repeats every few seconds; log it once.
            if error != last_error {
                eprintln!("{error}");
                last_error = error;
            }
        }
        idle(&mut requests).await;
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::gaia::{decode, encode};
    use tokio::io::{AsyncReadExt, AsyncWriteExt, duplex};

    /// Fake headphones with one real setting, noise cancelling. When `touched`
    /// fires, it changes as if on the earbuds and a notification follows.
    async fn headphones(
        mut stream: tokio::io::DuplexStream,
        anc: Arc<Mutex<u8>>,
        mut touched: mpsc::Receiver<u8>,
    ) {
        let mut buf = Vec::new();
        loop {
            tokio::select! {
                n = stream.read_buf(&mut buf) => if n.unwrap() == 0 { return },
                Some(value) = touched.recv() => {
                    *anc.lock().unwrap() = value;
                    stream.write_all(&encode(0x1A85, &[value])).await.unwrap();
                }
            }
            while let Some(f) = decode(&mut buf) {
                let payload = match f.command {
                    0x1A04 => {
                        *anc.lock().unwrap() = f.payload[0];
                        vec![]
                    }
                    0x1A05 => vec![*anc.lock().unwrap()],
                    0x1A01 => vec![1, 0, 3, 0],
                    0x1000 => vec![0, 0xC4, 0x3C],
                    _ => vec![0],
                };
                stream
                    .write_all(&encode(f.command | 0x0100, &payload))
                    .await
                    .unwrap();
            }
        }
    }

    #[tokio::test]
    async fn serve_applies_requests_follows_touches_and_ends_on_disconnect() {
        let (ours, theirs) = duplex(1024);
        let anc = Arc::new(Mutex::new(1));
        let (touch, touched) = mpsc::channel(1);
        let fake = tokio::spawn(headphones(theirs, anc.clone(), touched));
        let (tx, mut rx) = mpsc::channel(8);
        let seen = RefCell::new(Vec::new());
        let (published_tx, mut published) = mpsc::channel(8);
        let mut client = Client::new(ours);
        let service = serve(&mut client, &mut rx, async |s: Option<Status>| {
            seen.borrow_mut().push(s.unwrap().anc);
            published_tx.send(()).await.unwrap();
        });
        let user = async {
            published.recv().await.unwrap();
            for (change, ok) in [
                (Change::Anc(false), true),
                (Change::Transparency(101), false),
            ] {
                let (reply, result) = oneshot::channel();
                tx.send(Request { change, reply }).await.ok().unwrap();
                assert_eq!(result.await.unwrap().is_ok(), ok);
            }
            published.recv().await.unwrap();
            assert_eq!(*anc.lock().unwrap(), 0);
            touch.send(1).await.unwrap();
            published.recv().await.unwrap();
            fake.abort();
        };
        let (result, ()) = timeout(Duration::from_secs(5), async {
            tokio::join!(service, user)
        })
        .await
        .unwrap();
        assert!(result.is_err());
        assert_eq!(*seen.borrow(), [true, false, true]);
    }
}
