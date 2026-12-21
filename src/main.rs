use anyhow::{Context, Result, bail};
use bluer::Session;
use clap::{Parser, Subcommand, ValueEnum};
use earmark::daemon::{self, ApiProxy};
use earmark::gaia::Status;
use futures::StreamExt;

/// Control Sennheiser headphones from Linux.
#[derive(Parser)]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Show battery, noise control and EQ
    Status,
    /// Turn noise cancelling on or off
    Anc { state: Switch },
    /// Set how much outside sound comes through
    Transparency {
        #[arg(value_parser = clap::value_parser!(u8).range(0..=100))]
        level: u8,
    },
    /// Set the EQ: one gain in dB per band, lowest band first
    Eq {
        #[arg(required = true, allow_negative_numbers = true)]
        gains: Vec<f32>,
    },
    /// Print changes as they happen, until Ctrl-C
    Watch,
    /// Run in the background with a tray icon
    Daemon,
}

#[derive(Clone, Copy, PartialEq, ValueEnum)]
enum Switch {
    On,
    Off,
}

fn print(s: &Status) {
    let eq: Vec<_> = s.eq.iter().map(|g| format!("{g:+.1}")).collect();
    println!("Model             {}", s.model);
    println!("Firmware          {}", s.firmware);
    println!("Battery           {}", s.battery_text());
    println!("Noise cancelling  {}", if s.anc { "on" } else { "off" });
    println!("Transparency      {}", s.transparency);
    println!("EQ (dB)           {}", eq.join("  "));
}

/// The background service, if it runs. It holds the control channel, so commands must go through it.
async fn running_daemon() -> Option<ApiProxy<'static>> {
    let bus = zbus::Connection::session().await.ok()?;
    let names = zbus::fdo::DBusProxy::new(&bus).await.ok()?;
    let running = names
        .name_has_owner(daemon::BUS_NAME.try_into().ok()?)
        .await
        .ok()?;
    if running {
        ApiProxy::new(&bus).await.ok()
    } else {
        None
    }
}

async fn through_daemon(daemon: &ApiProxy<'_>, command: Command) -> Result<()> {
    match command {
        Command::Status => match &daemon.devices().await?[..] {
            [] => bail!("no headphones connected"),
            devices => devices.iter().for_each(print),
        },
        Command::Anc { state } => daemon.set_anc(state == Switch::On).await?,
        Command::Transparency { level } => daemon.set_transparency(level).await?,
        Command::Eq { gains } => daemon.set_eq(gains).await?,
        Command::Watch => {
            let mut changes = daemon.receive_changed().await?;
            daemon.devices().await?.iter().for_each(print);
            while let Some(change) = changes.next().await {
                println!();
                match &change.args()?.devices[..] {
                    [] => println!("Disconnected"),
                    devices => devices.iter().for_each(print),
                }
            }
        }
        Command::Daemon => bail!("the service is already running"),
    }
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let command = Cli::parse().command;
    if let Some(daemon) = running_daemon().await {
        return through_daemon(&daemon, command).await;
    }
    let session = Session::new()
        .await
        .context("cannot reach the Bluetooth service")?;
    if let Command::Daemon = command {
        return daemon::run(&session).await;
    }
    let mut link = earmark::connect(&session).await?;
    let client = &mut link.client;
    match command {
        Command::Status => print(&client.status().await?),
        Command::Anc { state } => client.set_anc(state == Switch::On).await?,
        Command::Transparency { level } => client.set_transparency(level).await?,
        Command::Eq { gains } => client.set_eq(&gains).await?,
        Command::Watch => {
            client.subscribe().await?;
            let mut last = None;
            loop {
                let status = client.status().await?;
                if last.as_ref() != Some(&status) {
                    print(&status);
                    println!();
                    last = Some(status);
                }
                client.wait_for_change().await?;
            }
        }
        Command::Daemon => unreachable!("handled above"),
    }
    Ok(())
}
