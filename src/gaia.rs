//! Sennheiser control protocol: Qualcomm GAIA v3 with vendor ID 0x0495.
//!
//! Frame: `FF 03 | payload length (u16 BE) | vendor (u16 BE) | command (u16 BE) | payload`.

use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::{Instant, sleep, timeout};
use zbus::zvariant::Type;

const START: [u8; 2] = [0xFF, 0x03];
const HEADER: usize = 8;
const VENDOR: u16 = 0x0495;
const NOTIFICATION: u16 = 0x0080;
const RESPONSE: u16 = 0x0100;
const ERROR: u16 = 0x0180;
const REPLY_TIMEOUT: Duration = Duration::from_secs(2);

const REGISTER: u16 = 0x0007;
const GET_BATTERY: u16 = 0x0603;
const GET_EQ_CONFIG: u16 = 0x1000;
const SET_EQ_BAND: u16 = 0x1001;
const GET_EQ_BAND: u16 = 0x1002;
const GET_FIRMWARE: u16 = 0x1201;
const GET_MODEL: u16 = 0x1206;
const SET_TOUCH_LOCK: u16 = 0x1606;
const GET_TOUCH_LOCK: u16 = 0x1607;
const SET_TRANSPARENCY_STRENGTH: u16 = 0x1802;
const GET_TRANSPARENCY_STRENGTH: u16 = 0x1803;
const SET_TRANSPARENT_HEARING: u16 = 0x1804;
const GET_TRANSPARENT_HEARING: u16 = 0x1805;
/// Payload of both: pairs of sub-mode and value.
const SET_SUB_MODE: u16 = 0x1A00;
const GET_SUB_MODES: u16 = 0x1A01;
const SET_TRANSPARENCY: u16 = 0x1A02;
const GET_TRANSPARENCY: u16 = 0x1A03;
const SET_ANC: u16 = 0x1A04;
const GET_ANC: u16 = 0x1A05;

const SUB_MODE_WIND: u8 = 1;
const SUB_MODE_ADAPTIVE: u8 = 3;

/// Features to watch: battery, user EQ, noise control.
const WATCHED_FEATURES: [u8; 3] = [3, 8, 13];
/// Touch lock, and the only place where the Momentum Sport announces transparency changes.
/// Not known to exist on every model.
const WATCHED_ON_SPORT: [u8; 2] = [11, 12];
/// The Momentum Sport took up to 0.4 s to switch transparency.
const APPLY_TIMEOUT: Duration = Duration::from_secs(2);
const APPLY_POLL: Duration = Duration::from_millis(100);

#[derive(Debug, PartialEq)]
pub(crate) struct Frame {
    pub vendor: u16,
    pub command: u16,
    pub payload: Vec<u8>,
}

pub(crate) fn encode(command: u16, payload: &[u8]) -> Vec<u8> {
    let len = u16::try_from(payload.len()).expect("payloads are a few bytes");
    let mut out = START.to_vec();
    for word in [len, VENDOR, command] {
        out.extend(word.to_be_bytes());
    }
    out.extend(payload);
    out
}

/// Removes and returns the first complete frame, skipping bytes before a frame start.
pub(crate) fn decode(buf: &mut Vec<u8>) -> Option<Frame> {
    let start = buf
        .windows(2)
        .position(|w| w == START)
        // Keep a trailing FF: its 03 may arrive in the next read.
        .unwrap_or(buf.len() - usize::from(buf.last() == Some(&START[0])));
    buf.drain(..start);
    if buf.len() < HEADER {
        return None;
    }
    let word = |i: usize| u16::from_be_bytes([buf[i], buf[i + 1]]);
    let end = HEADER + usize::from(word(2));
    if buf.len() < end {
        return None;
    }
    let frame = Frame {
        vendor: word(4),
        command: word(6),
        payload: buf[HEADER..end].to_vec(),
    };
    buf.drain(..end);
    Some(frame)
}

/// Also the wire format of the D-Bus API: changing a field changes the API.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[zvariant(crate = "zbus::zvariant")]
pub struct Status {
    pub model: String,
    pub firmware: String,
    /// Percentages: one for headphones; left, right and case for earbuds.
    /// 255, or 0 for earbuds, means not known, as seen just after connecting.
    pub battery: Vec<u8>,
    pub anc: bool,
    pub transparency: u8,
    /// Whether the model has levels between 0 (off) and 100 (on).
    pub transparency_levels: bool,
    /// How much outside sound transparency mode lets in, 1 to 100. Kept while the mode is off.
    pub transparency_strength: u8,
    pub has_transparency_strength: bool,
    /// Adjusts noise cancelling to the surroundings. The headphones hold transparency at 0 meanwhile.
    pub adaptive: bool,
    /// Whether adaptive does anything on this model.
    pub has_adaptive: bool,
    /// Wind noise reduction, as an index into `WIND_LABELS`.
    pub wind: u8,
    /// Whether the model has automatic wind reduction, besides off and on.
    pub wind_auto: bool,
    pub touch: bool,
    /// Whether the touch controls can be turned on and off.
    pub has_touch: bool,
    /// Gain in dB per band, lowest band first.
    pub eq: Vec<f32>,
    /// Lowest and highest gain in dB.
    pub eq_range: (f32, f32),
}

/// Names for `Status::wind`.
pub const WIND_LABELS: [&str; 3] = ["Off", "Max", "Auto"];

/// Names and values offered for `Status::transparency_strength`.
pub const STRENGTHS: [(&str, u8); 3] = [("Low", 1), ("Medium", 50), ("High", 100)];

impl Status {
    pub fn battery_text(&self) -> String {
        let format = |level: &u8, min| match level {
            0..=100 if *level >= min => format!("{level}%"),
            _ => "unknown".to_owned(),
        };
        if let [level] = &self.battery[..] {
            return format(level, 0);
        }
        ["Left", "Right", "Case"]
            .iter()
            .zip(&self.battery)
            .map(|(name, level)| format!("{name} {}", format(level, 1)))
            .collect::<Vec<_>>()
            .join(" · ")
    }
}

/// The noise settings as one choice, like the triple tap on the Momentum Sport.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Type, clap::ValueEnum)]
#[zvariant(crate = "zbus::zvariant")]
pub enum NoiseMode {
    #[value(name = "anc")]
    Cancelling,
    /// Only for models with `Status::has_noise_modes`
    #[value(name = "wind")]
    AntiWind,
    Transparency,
    Off,
}

impl NoiseMode {
    pub const ALL: [Self; 4] = [
        Self::Cancelling,
        Self::AntiWind,
        Self::Transparency,
        Self::Off,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Cancelling => "Noise cancelling",
            Self::AntiWind => "Anti-wind",
            Self::Transparency => "Transparency",
            Self::Off => "Off",
        }
    }
}

impl Status {
    /// The closest of `STRENGTHS`, as another app may have set a value in between.
    pub fn strength_index(&self) -> usize {
        match self.transparency_strength {
            0..=25 => 0,
            26..=75 => 1,
            _ => 2,
        }
    }

    /// Whether the noise settings are one choice. Other models can combine them,
    /// and have transparency levels.
    pub fn has_noise_modes(&self) -> bool {
        !self.transparency_levels
    }

    /// Any transparency level from 50 counts as transparency mode. In that mode the
    /// Momentum Sport still reports noise cancelling, and maybe wind reduction, as on.
    pub fn noise_mode(&self) -> NoiseMode {
        match self {
            s if s.transparency >= 50 => NoiseMode::Transparency,
            s if !s.anc => NoiseMode::Off,
            s if s.has_noise_modes() && s.wind > 0 => NoiseMode::AntiWind,
            _ => NoiseMode::Cancelling,
        }
    }

    /// What the hotkey switches to.
    pub fn next_noise_mode(&self) -> NoiseMode {
        match self.noise_mode() {
            NoiseMode::Off => NoiseMode::Cancelling,
            NoiseMode::Cancelling | NoiseMode::AntiWind => NoiseMode::Transparency,
            NoiseMode::Transparency => NoiseMode::Off,
        }
    }
}

/// One request at a time over any byte stream, so tests can use an in-memory one.
pub struct Client<S> {
    stream: S,
    buf: Vec<u8>,
    /// A notification arrived since the last `status` began.
    changed: bool,
}

impl<S: AsyncRead + AsyncWrite + Unpin> Client<S> {
    pub fn new(stream: S) -> Self {
        Self {
            stream,
            buf: Vec::new(),
            changed: false,
        }
    }

    async fn next_frame(&mut self) -> Result<Frame> {
        loop {
            if let Some(frame) = decode(&mut self.buf) {
                return Ok(frame);
            }
            let n = self.stream.read_buf(&mut self.buf).await?;
            ensure!(n > 0, "headphones closed the control channel");
        }
    }

    async fn request(&mut self, command: u16, payload: &[u8]) -> Result<Vec<u8>> {
        self.stream.write_all(&encode(command, payload)).await?;
        let reply = async {
            loop {
                let f = self.next_frame().await?;
                if f.vendor != VENDOR {
                    continue;
                }
                if f.command == command | RESPONSE {
                    return Ok(f.payload);
                }
                if f.command == command | ERROR {
                    bail!(
                        "headphones rejected command {command:04x}: error {:02x?}",
                        f.payload
                    );
                }
                self.changed |= is_notification(&f);
            }
        };
        timeout(REPLY_TIMEOUT, reply)
            .await
            .with_context(|| format!("no reply to command {command:04x}"))?
    }

    async fn get_byte(&mut self, command: u16, payload: &[u8]) -> Result<u8> {
        let reply = self.request(command, payload).await?;
        reply
            .first()
            .copied()
            .with_context(|| format!("empty reply to {command:04x}"))
    }

    pub async fn anc(&mut self) -> Result<bool> {
        Ok(self.get_byte(GET_ANC, &[]).await? != 0)
    }

    pub async fn set_anc(&mut self, on: bool) -> Result<()> {
        self.request(SET_ANC, &[on.into()]).await?;
        ensure!(
            self.anc().await? == on,
            "headphones did not apply the noise-cancelling change"
        );
        Ok(())
    }

    /// `levels` is `Status::transparency_levels`.
    pub async fn transparency(&mut self, levels: bool) -> Result<u8> {
        if levels {
            self.get_byte(GET_TRANSPARENCY, &[]).await
        } else {
            let on = self.get_byte(GET_TRANSPARENT_HEARING, &[]).await? != 0;
            Ok(if on { 100 } else { 0 })
        }
    }

    async fn sub_mode(&mut self, mode: u8) -> Result<u8> {
        let pairs = self.request(GET_SUB_MODES, &[]).await?;
        let (pairs, _) = pairs.as_chunks::<2>();
        let value = pairs
            .iter()
            .find(|[m, _]| *m == mode)
            .map(|[_, value]| *value);
        value.with_context(|| format!("headphones have no noise sub-mode {mode}"))
    }

    async fn set_sub_mode(&mut self, mode: u8, value: u8) -> Result<()> {
        self.request(SET_SUB_MODE, &[mode, value]).await?;
        let now = self.sub_mode(mode).await?;
        ensure!(now == value, "noise sub-mode {mode} is {now}, not {value}");
        Ok(())
    }

    pub async fn set_adaptive(&mut self, on: bool) -> Result<()> {
        ensure!(
            !on || !is_momentum_sport(&self.model().await?),
            "these headphones don't have adaptive noise cancelling"
        );
        self.set_sub_mode(SUB_MODE_ADAPTIVE, on.into()).await
    }

    /// 0 off, 1 max, 2 automatic. The headphones store any value, so check it here.
    pub async fn set_wind(&mut self, value: u8) -> Result<()> {
        let max = if is_momentum_sport(&self.model().await?) {
            1
        } else {
            2
        };
        ensure!(
            value <= max,
            "these headphones don't have that wind setting"
        );
        self.set_sub_mode(SUB_MODE_WIND, value).await
    }

    pub async fn set_noise_mode(&mut self, mode: NoiseMode) -> Result<()> {
        let one_choice = is_momentum_sport(&self.model().await?);
        ensure!(
            one_choice || mode != NoiseMode::AntiWind,
            "these headphones combine wind reduction with other modes; set it separately"
        );
        if mode != NoiseMode::Transparency {
            self.set_transparency(0).await?;
        }
        if one_choice {
            match mode {
                NoiseMode::Cancelling => self.set_wind(0).await?,
                NoiseMode::AntiWind => self.set_wind(1).await?,
                NoiseMode::Transparency | NoiseMode::Off => {}
            }
        }
        // On in transparency mode too, as when it is chosen by tapping the Momentum Sport.
        let anc = mode != NoiseMode::Off;
        if self.anc().await? != anc {
            self.set_anc(anc).await?;
        }
        // Last, as turning noise cancelling on turns this off.
        if mode == NoiseMode::Transparency {
            self.set_transparency(100).await?;
        }
        Ok(())
    }

    /// Reads only the noise settings again, which is faster than `status`.
    pub async fn update_noise(&mut self, status: &mut Status) -> Result<()> {
        status.anc = self.anc().await?;
        status.transparency = self.transparency(status.transparency_levels).await?;
        if status.has_transparency_strength {
            status.transparency_strength = self.get_byte(GET_TRANSPARENCY_STRENGTH, &[]).await?;
        }
        status.adaptive = self.sub_mode(SUB_MODE_ADAPTIVE).await? != 0;
        status.wind = self.sub_mode(SUB_MODE_WIND).await?;
        Ok(())
    }

    async fn model(&mut self) -> Result<String> {
        let model = self.request(GET_MODEL, &[]).await?;
        Ok(String::from_utf8_lossy(&model)
            .trim_end_matches('\0')
            .to_owned())
    }

    pub async fn set_transparency(&mut self, level: u8) -> Result<()> {
        ensure!(level <= 100, "transparency must be 0 to 100");
        let levels = !is_momentum_sport(&self.model().await?);
        ensure!(
            levels || matches!(level, 0 | 100),
            "these headphones can only turn transparency on or off"
        );
        // With adaptive on, the headphones accept a level but ignore it.
        if levels && level > 0 && self.sub_mode(SUB_MODE_ADAPTIVE).await? != 0 {
            self.set_adaptive(false).await?;
        }
        // On the Momentum Sport the strength is only audible with noise cancelling on
        // underneath. Turn it on first, as that turns transparency off.
        if !levels && level > 0 && !self.anc().await? {
            self.set_anc(true).await?;
        }
        if levels {
            self.request(SET_TRANSPARENCY, &[level]).await?;
        } else {
            self.request(SET_TRANSPARENT_HEARING, &[(level > 0).into()])
                .await?;
        }
        let (get, want) = if levels {
            (GET_TRANSPARENCY, level)
        } else {
            (GET_TRANSPARENT_HEARING, (level > 0).into())
        };
        self.wait_until_applied(get, want).await
    }

    /// For models with `Status::has_transparency_strength`. Doesn't turn transparency on.
    pub async fn set_transparency_strength(&mut self, value: u8) -> Result<()> {
        ensure!(
            (1..=100).contains(&value),
            "transparency strength must be 1 to 100"
        );
        ensure!(
            is_momentum_sport(&self.model().await?),
            "these headphones don't have a separate transparency strength"
        );
        self.request(SET_TRANSPARENCY_STRENGTH, &[value]).await?;
        self.wait_until_applied(GET_TRANSPARENCY_STRENGTH, value)
            .await?;
        // Another app may have turned transparency on without noise cancelling.
        if self.transparency(false).await? > 0 && !self.anc().await? {
            self.set_transparency(100).await?;
        }
        Ok(())
    }

    /// Touch controls on the headphones. The setting itself is a lock, so it is inverted.
    pub async fn set_touch(&mut self, on: bool) -> Result<()> {
        self.request(SET_TOUCH_LOCK, &[(!on).into()]).await?;
        self.wait_until_applied(GET_TOUCH_LOCK, (!on).into()).await
    }

    async fn wait_until_applied(&mut self, get: u16, want: u8) -> Result<()> {
        let deadline = Instant::now() + APPLY_TIMEOUT;
        let mut now = self.get_byte(get, &[]).await?;
        while now != want && Instant::now() < deadline {
            sleep(APPLY_POLL).await;
            now = self.get_byte(get, &[]).await?;
        }
        ensure!(now == want, "headphones report {now}, not {want}");
        Ok(())
    }

    /// Band count, then minimum and maximum gain in tenths of a dB.
    async fn eq_config(&mut self) -> Result<(u8, i8, i8)> {
        match self.request(GET_EQ_CONFIG, &[]).await?[..] {
            [bands, min, max, ..] => Ok((bands, min.cast_signed(), max.cast_signed())),
            ref other => bail!("unexpected EQ configuration {other:02x?}"),
        }
    }

    async fn eq_band(&mut self, band: u8) -> Result<i8> {
        Ok(self.get_byte(GET_EQ_BAND, &[band]).await?.cast_signed())
    }

    /// Gain per band, and the allowed range, in dB.
    async fn eq(&mut self) -> Result<(Vec<f32>, (f32, f32))> {
        let (bands, min, max) = self.eq_config().await?;
        let mut gains = Vec::new();
        for band in 0..bands {
            gains.push(f32::from(self.eq_band(band).await?) / 10.0);
        }
        Ok((gains, (f32::from(min) / 10.0, f32::from(max) / 10.0)))
    }

    pub async fn set_eq(&mut self, gains: &[f32]) -> Result<()> {
        let (bands, min, max) = self.eq_config().await?;
        ensure!(
            gains.len() == usize::from(bands),
            "these headphones have {bands} EQ bands"
        );
        let range = f32::from(min) / 10.0..=f32::from(max) / 10.0;
        // Check everything first, so a bad value can't leave the EQ half changed.
        for gain in gains {
            ensure!(
                range.contains(gain),
                "EQ gain {gain} is outside {range:?} dB"
            );
        }
        for (band, gain) in (0..bands).zip(gains) {
            let tenths = (gain * 10.0).round() as i8;
            self.request(SET_EQ_BAND, &[band, tenths.cast_unsigned()])
                .await?;
            let now = self.eq_band(band).await?;
            ensure!(
                now == tenths,
                "EQ band {band} is {now}, not {tenths} (tenths of a dB)"
            );
        }
        Ok(())
    }

    /// Waits until the headphones report any change. Needs `subscribe` first. Cancel safe.
    pub async fn wait_for_change(&mut self) -> Result<()> {
        while !self.changed {
            let frame = self.next_frame().await?;
            self.changed = is_notification(&frame);
        }
        Ok(())
    }

    pub async fn status(&mut self) -> Result<Status> {
        // Cleared first, so a change during the reads below triggers another read.
        self.changed = false;
        let model = self.model().await?;
        let levels = !is_momentum_sport(&model);
        let firmware = self.request(GET_FIRMWARE, &[]).await?;
        // Models without the setting reject this. If the connection broke, the next request fails.
        let touch_lock = self.get_byte(GET_TOUCH_LOCK, &[]).await.ok();
        let strength = if levels {
            None
        } else {
            self.get_byte(GET_TRANSPARENCY_STRENGTH, &[]).await.ok()
        };
        let (eq, eq_range) = self.eq().await?;
        Ok(Status {
            transparency_levels: levels,
            transparency_strength: strength.unwrap_or(0),
            has_transparency_strength: strength.is_some(),
            has_adaptive: levels,
            wind_auto: levels,
            touch: touch_lock == Some(0),
            has_touch: touch_lock.is_some(),
            model,
            firmware: firmware
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| u16::from_be_bytes(*b).to_string())
                .collect::<Vec<_>>()
                .join("."),
            battery: self.request(GET_BATTERY, &[]).await?,
            anc: self.anc().await?,
            transparency: self.transparency(levels).await?,
            adaptive: self.sub_mode(SUB_MODE_ADAPTIVE).await? != 0,
            wind: self.sub_mode(SUB_MODE_WIND).await?,
            eq,
            eq_range,
        })
    }

    pub async fn subscribe(&mut self) -> Result<()> {
        for feature in WATCHED_FEATURES {
            self.request(REGISTER, &[feature]).await?;
        }
        if is_momentum_sport(&self.model().await?) {
            for feature in WATCHED_ON_SPORT {
                self.request(REGISTER, &[feature]).await?;
            }
        }
        Ok(())
    }
}

/// Has fewer noise settings than other models. It stores and reports back transparency
/// levels, adaptive and automatic wind reduction too, but levels and adaptive make no
/// audible difference, and Sennheiser's app reportedly offers none of them.
fn is_momentum_sport(model: &str) -> bool {
    model.starts_with("MSPORT")
}

fn is_notification(frame: &Frame) -> bool {
    frame.vendor == VENDOR && frame.command & ERROR == NOTIFICATION
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{DuplexStream, duplex};

    fn reply(command: u16, payload: &[u8]) -> Vec<u8> {
        encode(command | RESPONSE, payload)
    }

    /// Fake headphones: expects each request in order and answers with the paired bytes.
    fn fake(script: Vec<(Vec<u8>, Vec<u8>)>) -> Client<DuplexStream> {
        let (ours, mut theirs) = duplex(1024);
        tokio::spawn(async move {
            for (expected, answer) in script {
                let mut got = vec![0; expected.len()];
                theirs.read_exact(&mut got).await.unwrap();
                assert_eq!(got, expected);
                // Byte by byte, to exercise reassembly.
                for byte in answer {
                    theirs.write_all(&[byte]).await.unwrap();
                }
            }
        });
        Client::new(ours)
    }

    #[test]
    fn framing() {
        assert_eq!(encode(GET_BATTERY, &[]), [0xFF, 3, 0, 0, 4, 0x95, 6, 3]);
        let battery = |v| Frame {
            vendor: VENDOR,
            command: 0x0703,
            payload: vec![v],
        };
        // Junk, two frames in one read, then an incomplete one.
        let mut buf = vec![0x00, 0xFF, 0x42];
        buf.extend(reply(GET_BATTERY, &[42]));
        buf.extend(reply(GET_BATTERY, &[43]));
        buf.extend([0xFF, 3, 0, 1]);
        assert_eq!(decode(&mut buf), Some(battery(42)));
        assert_eq!(decode(&mut buf), Some(battery(43)));
        assert_eq!(decode(&mut buf), None);
        assert_eq!(buf, [0xFF, 3, 0, 1]);
        // A frame start split across reads survives; junk and empty buffers don't panic.
        let mut buf = vec![1, 2, 0xFF];
        assert_eq!(decode(&mut buf), None);
        assert_eq!(buf, [0xFF]);
        assert_eq!(decode(&mut Vec::new()), None);
    }

    /// Replies captured from a Momentum Sport, firmware 3.18.51.
    #[tokio::test]
    async fn status_from_momentum_sport_capture() {
        let mut script = vec![
            (
                encode(GET_MODEL, &[]),
                reply(GET_MODEL, b"MSPORT1 Graphite\0"),
            ),
            (
                encode(GET_FIRMWARE, &[]),
                reply(GET_FIRMWARE, &[0, 3, 0, 0x12, 0, 0x33]),
            ),
            (
                encode(GET_BATTERY, &[]),
                reply(GET_BATTERY, &[255, 80, 100]),
            ),
            (encode(GET_ANC, &[]), reply(GET_ANC, &[1])),
            (
                encode(GET_TRANSPARENT_HEARING, &[]),
                reply(GET_TRANSPARENT_HEARING, &[0]),
            ),
        ];
        for _ in 0..2 {
            script.push((
                encode(GET_SUB_MODES, &[]),
                reply(GET_SUB_MODES, &[1, 0, 2, 0, 3, 0]),
            ));
        }
        let mut eq = vec![(
            encode(GET_EQ_CONFIG, &[]),
            reply(GET_EQ_CONFIG, &[5, 0xC4, 0x3C, 0, 0]),
        )];
        for band in 0..5 {
            eq.push((encode(GET_EQ_BAND, &[band]), reply(GET_EQ_BAND, &[0])));
        }
        eq.insert(
            0,
            (encode(GET_TOUCH_LOCK, &[]), reply(GET_TOUCH_LOCK, &[1])),
        );
        eq.insert(
            1,
            (
                encode(GET_TRANSPARENCY_STRENGTH, &[]),
                reply(GET_TRANSPARENCY_STRENGTH, &[100]),
            ),
        );
        script.splice(2..2, eq);
        let expected = Status {
            model: "MSPORT1 Graphite".into(),
            firmware: "3.18.51".into(),
            battery: vec![255, 80, 100],
            anc: true,
            transparency: 0,
            transparency_levels: false,
            transparency_strength: 100,
            has_transparency_strength: true,
            adaptive: false,
            has_adaptive: false,
            wind: 0,
            wind_auto: false,
            touch: false,
            has_touch: true,
            eq: vec![0.0; 5],
            eq_range: (-6.0, 6.0),
        };
        assert_eq!(fake(script).status().await.unwrap(), expected);
        assert_eq!(
            expected.battery_text(),
            "Left unknown · Right 80% · Case 100%"
        );
        let headphones = Status {
            battery: vec![42],
            ..expected.clone()
        };
        assert_eq!(headphones.battery_text(), "42%");

        for (i, (_, value)) in STRENGTHS.iter().enumerate() {
            let status = Status {
                transparency_strength: *value,
                ..expected.clone()
            };
            assert_eq!(status.strength_index(), i);
        }

        use NoiseMode::*;
        for (anc, wind, transparency, mode, next) in [
            (true, 0, 0, Cancelling, Transparency),
            (true, 1, 0, AntiWind, Transparency),
            // Reported like this after tapping to transparency.
            (true, 1, 100, Transparency, Off),
            (false, 1, 0, Off, Cancelling),
        ] {
            let status = Status {
                anc,
                wind,
                transparency,
                ..expected.clone()
            };
            assert_eq!(
                (status.noise_mode(), status.next_noise_mode()),
                (mode, next)
            );
        }
    }

    #[tokio::test]
    async fn set_skips_notifications_and_checks_the_result() {
        let mut noisy = encode(0x1A85, &[0]);
        noisy.extend(reply(SET_ANC, &[]));
        let set = (encode(SET_ANC, &[0]), noisy);
        let ok = vec![set.clone(), (encode(GET_ANC, &[]), reply(GET_ANC, &[0]))];
        fake(ok).set_anc(false).await.unwrap();
        let ignored = vec![set, (encode(GET_ANC, &[]), reply(GET_ANC, &[1]))];
        assert!(fake(ignored).set_anc(false).await.is_err());
        let rejected = vec![(encode(SET_ANC, &[0]), encode(SET_ANC | ERROR, &[5]))];
        let error = fake(rejected).set_anc(false).await.unwrap_err();
        assert!(error.to_string().contains("rejected"), "{error}");
    }

    #[tokio::test]
    async fn noise_settings_depend_on_the_model() {
        let modes = |wind, adaptive| {
            let pairs = [1, wind, 2, 0, 3, adaptive];
            (encode(GET_SUB_MODES, &[]), reply(GET_SUB_MODES, &pairs))
        };
        let model = |name: &[u8]| (encode(GET_MODEL, &[]), reply(GET_MODEL, name));
        let script = vec![
            model(b"M4AEBT Black\0"),
            modes(0, 1),
            (encode(SET_SUB_MODE, &[3, 0]), reply(SET_SUB_MODE, &[])),
            modes(0, 0),
            (
                encode(SET_TRANSPARENCY, &[40]),
                reply(SET_TRANSPARENCY, &[]),
            ),
            (
                encode(GET_TRANSPARENCY, &[]),
                reply(GET_TRANSPARENCY, &[40]),
            ),
        ];
        fake(script).set_transparency(40).await.unwrap();

        let sport = vec![
            model(b"MSPORT1 Graphite\0"),
            (encode(GET_ANC, &[]), reply(GET_ANC, &[1])),
            (
                encode(SET_TRANSPARENT_HEARING, &[1]),
                reply(SET_TRANSPARENT_HEARING, &[]),
            ),
            // Applied a moment later.
            (
                encode(GET_TRANSPARENT_HEARING, &[]),
                reply(GET_TRANSPARENT_HEARING, &[0]),
            ),
            (
                encode(GET_TRANSPARENT_HEARING, &[]),
                reply(GET_TRANSPARENT_HEARING, &[1]),
            ),
        ];
        fake(sport).set_transparency(100).await.unwrap();
        let sport = vec![model(b"MSPORT1 Graphite\0")];
        assert!(fake(sport).set_transparency(40).await.is_err());
        let other = fake(vec![model(b"M4AEBT Black\0")])
            .set_transparency_strength(50)
            .await;
        assert!(other.is_err());
        assert!(fake(vec![]).set_transparency_strength(0).await.is_err());

        assert!(
            fake(vec![model(b"MSPORT1 Graphite\0")])
                .set_wind(2)
                .await
                .is_err()
        );
        let sport = vec![model(b"MSPORT1 Graphite\0")];
        assert!(fake(sport).set_adaptive(true).await.is_err());
        let auto = vec![
            model(b"M4AEBT Black\0"),
            (encode(SET_SUB_MODE, &[1, 2]), reply(SET_SUB_MODE, &[])),
            modes(2, 0),
        ];
        fake(auto).set_wind(2).await.unwrap();
    }

    /// Headphones that keep their settings. Like the Momentum Sport, they turn
    /// transparency off when noise cancelling is turned on.
    fn simulated(model: &'static [u8]) -> Client<DuplexStream> {
        let (ours, mut theirs) = duplex(1024);
        tokio::spawn(async move {
            let (mut anc, mut wind, mut hearing, mut level, mut strength) = (0, 0, 0, 0, 100);
            let mut buf = Vec::new();
            while theirs.read_buf(&mut buf).await.unwrap() > 0 {
                while let Some(f) = decode(&mut buf) {
                    let answer = match (f.command, &f.payload[..]) {
                        (GET_MODEL, _) => model.to_vec(),
                        (GET_ANC, _) => vec![anc],
                        (GET_SUB_MODES, _) => vec![1, wind, 2, 0, 3, 0],
                        (GET_TRANSPARENT_HEARING, _) => vec![hearing],
                        (GET_TRANSPARENCY, _) => vec![level],
                        (GET_TRANSPARENCY_STRENGTH, _) => vec![strength],
                        (SET_ANC, [on]) => {
                            anc = *on;
                            if anc == 1 {
                                hearing = 0;
                            }
                            vec![]
                        }
                        (SET_SUB_MODE, [SUB_MODE_WIND, value]) => {
                            wind = *value;
                            vec![]
                        }
                        (SET_TRANSPARENT_HEARING, [on]) => {
                            hearing = *on;
                            vec![]
                        }
                        (SET_TRANSPARENCY_STRENGTH, [value]) => {
                            strength = *value;
                            vec![]
                        }
                        (SET_TRANSPARENCY, [value]) => {
                            level = *value;
                            vec![]
                        }
                        other => panic!("unexpected {other:02x?}"),
                    };
                    theirs.write_all(&reply(f.command, &answer)).await.unwrap();
                }
            }
        });
        Client::new(ours)
    }

    #[tokio::test]
    async fn every_noise_mode_can_follow_every_other() {
        let mut status = Status {
            model: String::new(),
            firmware: String::new(),
            battery: vec![],
            anc: false,
            transparency: 0,
            transparency_levels: false,
            transparency_strength: 0,
            has_transparency_strength: false,
            adaptive: false,
            has_adaptive: false,
            wind: 0,
            wind_auto: false,
            touch: true,
            has_touch: true,
            eq: vec![],
            eq_range: (0.0, 0.0),
        };
        let mut sport = simulated(b"MSPORT1 Graphite\0");
        for from in NoiseMode::ALL {
            for to in NoiseMode::ALL {
                for mode in [from, to] {
                    sport.set_noise_mode(mode).await.unwrap();
                    sport.update_noise(&mut status).await.unwrap();
                    assert_eq!(status.noise_mode(), mode, "{from:?} to {to:?}");
                }
            }
        }
        // Where wind reduction is a setting of its own, modes leave it alone.
        let mut other = simulated(b"M4AEBT Black\0");
        status.transparency_levels = true;
        other.set_wind(2).await.unwrap();
        for mode in NoiseMode::ALL {
            let result = other.set_noise_mode(mode).await;
            assert_eq!(result.is_ok(), mode != NoiseMode::AntiWind);
            other.update_noise(&mut status).await.unwrap();
            assert_eq!(status.wind, 2);
            if result.is_ok() {
                assert_eq!(status.noise_mode(), mode);
            }
        }
    }

    #[tokio::test]
    async fn transparency_strength_is_audible_but_does_not_start_transparency() {
        let mut sport = simulated(b"MSPORT1 Graphite\0");
        sport.set_transparency_strength(1).await.unwrap();
        assert!(!sport.anc().await.unwrap());
        assert_eq!(sport.transparency(false).await.unwrap(), 0);
        // As another app may leave it: transparency without noise cancelling.
        sport.request(SET_TRANSPARENT_HEARING, &[1]).await.unwrap();
        sport.set_transparency_strength(50).await.unwrap();
        assert!(sport.anc().await.unwrap());
        assert_eq!(sport.transparency(false).await.unwrap(), 100);
        sport.set_noise_mode(NoiseMode::Off).await.unwrap();
        sport.set_transparency(100).await.unwrap();
        assert!(sport.anc().await.unwrap());
    }

    #[tokio::test]
    async fn touch_controls_are_an_inverted_lock() {
        let script = vec![
            (encode(SET_TOUCH_LOCK, &[0]), reply(SET_TOUCH_LOCK, &[])),
            (encode(GET_TOUCH_LOCK, &[]), reply(GET_TOUCH_LOCK, &[0])),
        ];
        fake(script).set_touch(true).await.unwrap();
    }

    #[tokio::test]
    async fn eq_encodes_negative_gain_and_rejects_bad_input_before_writing() {
        let config = || {
            (
                encode(GET_EQ_CONFIG, &[]),
                reply(GET_EQ_CONFIG, &[1, 0xC4, 0x3C, 0, 0]),
            )
        };
        let good = vec![
            config(),
            (encode(SET_EQ_BAND, &[0, 0xF1]), reply(SET_EQ_BAND, &[])),
            (encode(GET_EQ_BAND, &[0]), reply(GET_EQ_BAND, &[0xF1])),
        ];
        fake(good).set_eq(&[-1.5]).await.unwrap();
        for bad in [&[6.1][..], &[f32::NAN], &[0.0, 0.0]] {
            assert!(fake(vec![config()]).set_eq(bad).await.is_err());
        }
    }
}
