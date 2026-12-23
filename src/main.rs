use anyhow::{Context, Result, bail};
use bluer::Session;
use budkeeper::Link;
use budkeeper::daemon::{self, ApiProxy};
use budkeeper::gaia::{NoiseMode, STRENGTHS, Status, WIND_LABELS};
use budkeeper::presets::Presets;
use clap::{Parser, Subcommand, ValueEnum};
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
    /// Let outside sound through: on, off, or 0 to 100 where supported
    Transparency {
        #[arg(value_parser = parse_transparency)]
        level: u8,
    },
    /// Set how much outside sound transparency mode lets in, where supported
    Strength { value: Strength },
    /// Turn adaptive noise cancelling on or off, where supported. On resets transparency to 0
    Adaptive { state: Switch },
    /// Set wind noise reduction
    Wind { value: Wind },
    /// Turn the touch controls on the headphones on or off
    Touch { state: Switch },
    /// Set the EQ: one gain in dB per band, lowest band first
    Eq {
        #[arg(required = true, allow_negative_numbers = true)]
        gains: Vec<f32>,
    },
    /// Choose one noise mode
    Mode { mode: NoiseMode },
    /// Switch to the next noise mode: cancelling, transparency, off. Made for a keyboard shortcut
    Cycle,
    /// Save and apply named EQ settings
    #[command(subcommand)]
    Preset(PresetCommand),
    /// Print changes as they happen, until Ctrl-C
    Watch,
    /// Run in the background with a tray icon
    Daemon,
}

#[derive(Subcommand)]
enum PresetCommand {
    /// List presets for the connected headphones; * marks the current one
    List,
    /// Save the current EQ, replacing a preset with the same name
    Save { name: String },
    /// Apply a preset
    Apply { name: String },
    /// Delete a preset
    Delete { name: String },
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
    if s.has_noise_modes() {
        println!("Noise mode        {}", s.noise_mode().label());
        if s.has_transparency_strength {
            println!(
                "Transparency      {} strength ({}%)",
                STRENGTHS[s.strength_index()].0.to_lowercase(),
                s.transparency_strength
            );
        }
    } else {
        println!("Noise cancelling  {}", if s.anc { "on" } else { "off" });
        println!("Transparency      {}", s.transparency);
        if s.has_adaptive {
            println!(
                "Adaptive          {}",
                if s.adaptive { "on" } else { "off" }
            );
        }
        let wind = WIND_LABELS.get(usize::from(s.wind)).unwrap_or(&"unknown");
        println!("Anti-wind         {}", wind.to_lowercase());
    }
    if s.has_touch {
        println!("Touch controls    {}", if s.touch { "on" } else { "off" });
    }
    println!("EQ (dB)           {}", eq.join("  "));
}

fn parse_transparency(text: &str) -> Result<u8, String> {
    match text {
        "on" => Ok(100),
        "off" => Ok(0),
        _ => text
            .parse()
            .ok()
            .filter(|level| *level <= 100)
            .ok_or_else(|| "use on, off, or a number from 0 to 100".into()),
    }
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

#[derive(Clone, Copy, ValueEnum)]
enum Wind {
    Off,
    /// The only setting besides off on some models, such as the Momentum Sport
    #[value(alias = "on")]
    Max,
    Auto,
}

/// In the order of `STRENGTHS`.
#[derive(Clone, Copy, ValueEnum)]
enum Strength {
    Low,
    Medium,
    High,
}

/// The headphones, reached through the service or, when it isn't running, directly.
enum Headphones {
    Service(ApiProxy<'static>),
    Direct(Box<Link>),
}

impl Headphones {
    async fn status(&mut self) -> Result<Status> {
        match self {
            Self::Service(s) => s
                .devices()
                .await?
                .into_iter()
                .next()
                .context("no headphones connected"),
            Self::Direct(link) => link.client.status().await,
        }
    }

    async fn set_anc(&mut self, on: bool) -> Result<()> {
        match self {
            Self::Service(s) => Ok(s.set_anc(on).await?),
            Self::Direct(link) => link.client.set_anc(on).await,
        }
    }

    async fn set_transparency(&mut self, level: u8) -> Result<()> {
        match self {
            Self::Service(s) => Ok(s.set_transparency(level).await?),
            Self::Direct(link) => link.client.set_transparency(level).await,
        }
    }

    async fn set_transparency_strength(&mut self, value: u8) -> Result<()> {
        match self {
            Self::Service(s) => Ok(s.set_transparency_strength(value).await?),
            Self::Direct(link) => link.client.set_transparency_strength(value).await,
        }
    }

    async fn set_adaptive(&mut self, on: bool) -> Result<()> {
        match self {
            Self::Service(s) => Ok(s.set_adaptive(on).await?),
            Self::Direct(link) => link.client.set_adaptive(on).await,
        }
    }

    async fn set_wind(&mut self, value: u8) -> Result<()> {
        match self {
            Self::Service(s) => Ok(s.set_wind(value).await?),
            Self::Direct(link) => link.client.set_wind(value).await,
        }
    }

    async fn set_noise_mode(&mut self, mode: NoiseMode) -> Result<()> {
        match self {
            Self::Service(s) => Ok(s.set_noise_mode(mode).await?),
            Self::Direct(link) => link.client.set_noise_mode(mode).await,
        }
    }

    async fn set_eq(&mut self, gains: Vec<f32>) -> Result<()> {
        match self {
            Self::Service(s) => Ok(s.set_eq(gains).await?),
            Self::Direct(link) => link.client.set_eq(&gains).await,
        }
    }

    async fn set_touch(&mut self, on: bool) -> Result<()> {
        match self {
            Self::Service(s) => Ok(s.set_touch(on).await?),
            Self::Direct(link) => link.client.set_touch(on).await,
        }
    }

    async fn cycle(&mut self) -> Result<()> {
        let mode = self.status().await?.next_noise_mode();
        self.set_noise_mode(mode).await?;
        println!("{}", mode.label());
        Ok(())
    }

    async fn preset(&mut self, command: PresetCommand) -> Result<()> {
        let Status { model, eq, .. } = self.status().await?;
        let mut presets = Presets::load()?;
        match command {
            PresetCommand::List => {
                for name in presets.names(&model) {
                    let mark = if presets.matches(&model, &name, &eq) {
                        '*'
                    } else {
                        ' '
                    };
                    println!("{mark} {name}");
                }
            }
            PresetCommand::Save { name } => presets.save(&model, &name, &eq)?,
            PresetCommand::Apply { name } => {
                let gains = presets.get(&model, &name);
                self.set_eq(gains.with_context(|| format!("no preset named {name:?}"))?)
                    .await?;
            }
            PresetCommand::Delete { name } => presets.delete(&model, &name)?,
        }
        Ok(())
    }

    async fn watch(self) -> Result<()> {
        match self {
            Self::Service(service) => {
                let mut changes = service.receive_changed().await?;
                service.devices().await?.iter().for_each(print);
                while let Some(change) = changes.next().await {
                    println!();
                    match &change.args()?.devices[..] {
                        [] => println!("Disconnected"),
                        devices => devices.iter().for_each(print),
                    }
                }
                Ok(())
            }
            Self::Direct(mut link) => {
                link.client.subscribe().await?;
                let mut last = None;
                loop {
                    let status = link.client.status().await?;
                    if last.as_ref() != Some(&status) {
                        print(&status);
                        println!();
                        last = Some(status);
                    }
                    link.client.wait_for_change().await?;
                }
            }
        }
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let command = Cli::parse().command;
    let service = running_daemon().await;
    if matches!(command, Command::Daemon) && service.is_some() {
        bail!("the service is already running");
    }
    let mut headphones = match service {
        Some(service) => Headphones::Service(service),
        None => {
            let session = Session::new()
                .await
                .context("cannot reach the Bluetooth service")?;
            if matches!(command, Command::Daemon) {
                return daemon::run(&session).await;
            }
            Headphones::Direct(Box::new(budkeeper::connect(&session).await?))
        }
    };
    match command {
        Command::Status => print(&headphones.status().await?),
        Command::Anc { state } => headphones.set_anc(state == Switch::On).await?,
        Command::Transparency { level } => headphones.set_transparency(level).await?,
        Command::Strength { value } => {
            let (_, value) = STRENGTHS[value as usize];
            headphones.set_transparency_strength(value).await?;
        }
        Command::Adaptive { state } => headphones.set_adaptive(state == Switch::On).await?,
        Command::Wind { value } => headphones.set_wind(value as u8).await?,
        Command::Touch { state } => headphones.set_touch(state == Switch::On).await?,
        Command::Eq { gains } => headphones.set_eq(gains).await?,
        Command::Mode { mode } => headphones.set_noise_mode(mode).await?,
        Command::Cycle => headphones.cycle().await?,
        Command::Preset(command) => headphones.preset(command).await?,
        Command::Watch => headphones.watch().await?,
        Command::Daemon => unreachable!("handled above"),
    }
    Ok(())
}
