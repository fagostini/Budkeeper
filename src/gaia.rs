//! Sennheiser control protocol: Qualcomm GAIA v3 with vendor ID 0x0495.
//!
//! Frame: `FF 03 | payload length (u16 BE) | vendor (u16 BE) | command (u16 BE) | payload`.

use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::timeout;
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
const SET_TRANSPARENCY: u16 = 0x1A02;
const GET_TRANSPARENCY: u16 = 0x1A03;
const SET_ANC: u16 = 0x1A04;
const GET_ANC: u16 = 0x1A05;

/// Features to watch: battery, user EQ, noise control.
const WATCHED_FEATURES: [u8; 3] = [3, 8, 13];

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
    /// Percentages; 255 means not known yet, as seen just after connecting.
    /// The Momentum Sport reports three batteries; their order is unconfirmed.
    pub battery: Vec<u8>,
    pub anc: bool,
    pub transparency: u8,
    /// Gain in dB per band, lowest band first.
    pub eq: Vec<f32>,
    /// Lowest and highest gain in dB.
    pub eq_range: (f32, f32),
}

impl Status {
    pub fn battery_text(&self) -> String {
        let format = |level: &u8| match level {
            0..=100 => format!("{level}%"),
            _ => "unknown".to_owned(),
        };
        self.battery
            .iter()
            .map(format)
            .collect::<Vec<_>>()
            .join("  ")
    }
}

/// What the hotkey cycles through.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NoiseMode {
    Cancelling,
    Transparency,
    Off,
}

impl Status {
    /// Any transparency level from 50 counts as transparency mode.
    pub fn next_noise_mode(&self) -> NoiseMode {
        match (self.anc, self.transparency) {
            (false, _) => NoiseMode::Cancelling,
            (true, 0..50) => NoiseMode::Transparency,
            (true, _) => NoiseMode::Off,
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

    pub async fn transparency(&mut self) -> Result<u8> {
        self.get_byte(GET_TRANSPARENCY, &[]).await
    }

    pub async fn set_transparency(&mut self, level: u8) -> Result<()> {
        ensure!(level <= 100, "transparency must be 0 to 100");
        self.request(SET_TRANSPARENCY, &[level]).await?;
        let now = self.transparency().await?;
        ensure!(
            now == level,
            "headphones report transparency {now}, not {level}"
        );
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
        let model = self.request(GET_MODEL, &[]).await?;
        let firmware = self.request(GET_FIRMWARE, &[]).await?;
        let (eq, eq_range) = self.eq().await?;
        Ok(Status {
            model: String::from_utf8_lossy(&model)
                .trim_end_matches('\0')
                .to_owned(),
            firmware: firmware
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| u16::from_be_bytes(*b).to_string())
                .collect::<Vec<_>>()
                .join("."),
            battery: self.request(GET_BATTERY, &[]).await?,
            anc: self.anc().await?,
            transparency: self.transparency().await?,
            eq,
            eq_range,
        })
    }

    pub async fn subscribe(&mut self) -> Result<()> {
        for feature in WATCHED_FEATURES {
            self.request(REGISTER, &[feature]).await?;
        }
        Ok(())
    }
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
            (encode(GET_TRANSPARENCY, &[]), reply(GET_TRANSPARENCY, &[0])),
        ];
        let mut eq = vec![(
            encode(GET_EQ_CONFIG, &[]),
            reply(GET_EQ_CONFIG, &[5, 0xC4, 0x3C, 0, 0]),
        )];
        for band in 0..5 {
            eq.push((encode(GET_EQ_BAND, &[band]), reply(GET_EQ_BAND, &[0])));
        }
        script.splice(2..2, eq);
        let expected = Status {
            model: "MSPORT1 Graphite".into(),
            firmware: "3.18.51".into(),
            battery: vec![255, 80, 100],
            anc: true,
            transparency: 0,
            eq: vec![0.0; 5],
            eq_range: (-6.0, 6.0),
        };
        assert_eq!(fake(script).status().await.unwrap(), expected);
        assert_eq!(expected.battery_text(), "unknown  80%  100%");

        let next = |anc, transparency| {
            let status = Status {
                anc,
                transparency,
                ..expected.clone()
            };
            status.next_noise_mode()
        };
        assert_eq!(next(true, 0), NoiseMode::Transparency);
        assert_eq!(next(true, 100), NoiseMode::Off);
        assert_eq!(next(false, 100), NoiseMode::Cancelling);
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
