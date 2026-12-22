//! Named EQ settings, kept per headphone model in `~/.config/budkeeper/presets.toml`.

use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::{env, fs};

use anyhow::{Context, Result, ensure};

type Gains = Vec<f64>;

pub struct Presets {
    path: PathBuf,
    /// Model, then preset name.
    models: BTreeMap<String, BTreeMap<String, Gains>>,
}

/// To 0.1 dB, the headphones' own precision. Also keeps 0.3 from being saved as 0.300000012.
fn round(gains: &[f32]) -> Gains {
    gains
        .iter()
        .map(|g| (f64::from(*g) * 10.0).round() / 10.0)
        .collect()
}

impl Presets {
    pub fn load() -> Result<Self> {
        let config = env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| Some(env::home_dir()?.join(".config")))
            .context("no home folder")?;
        Self::load_from(config.join("budkeeper/presets.toml"))
    }

    fn load_from(path: PathBuf) -> Result<Self> {
        let models = match fs::read_to_string(&path) {
            Ok(text) => {
                toml::from_str(&text).with_context(|| format!("{} is damaged", path.display()))?
            }
            Err(e) if e.kind() == ErrorKind::NotFound => BTreeMap::new(),
            Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
        };
        Ok(Self { path, models })
    }

    pub fn names(&self, model: &str) -> Vec<String> {
        self.models
            .get(model)
            .into_iter()
            .flat_map(|p| p.keys().cloned())
            .collect()
    }

    pub fn get(&self, model: &str, name: &str) -> Option<Vec<f32>> {
        let gains = self.models.get(model)?.get(name)?;
        Some(gains.iter().map(|g| *g as f32).collect())
    }

    pub fn matches(&self, model: &str, name: &str, gains: &[f32]) -> bool {
        self.get(model, name)
            .is_some_and(|preset| round(&preset) == round(gains))
    }

    /// Adds the preset, replacing one with the same name.
    pub fn save(&mut self, model: &str, name: &str, gains: &[f32]) -> Result<()> {
        let name = name.trim();
        ensure!(!name.is_empty(), "a preset needs a name");
        ensure!(!gains.is_empty(), "these headphones have no EQ");
        self.models
            .entry(model.into())
            .or_default()
            .insert(name.into(), round(gains));
        self.write()
    }

    pub fn delete(&mut self, model: &str, name: &str) -> Result<()> {
        let removed = self
            .models
            .get_mut(model)
            .and_then(|presets| presets.remove(name));
        ensure!(removed.is_some(), "no preset named {name:?}");
        self.write()
    }

    fn write(&self) -> Result<()> {
        let text = toml::to_string(&self.models)?;
        // Written aside and renamed, so a crash can't leave half a file.
        let new = self.path.with_extension("toml.new");
        fs::create_dir_all(self.path.parent().context("no parent folder")?)
            .and_then(|()| fs::write(&new, text))
            .and_then(|()| fs::rename(&new, &self.path))
            .with_context(|| format!("cannot save {}", self.path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_survive_a_reload_and_damaged_files_are_kept() {
        let dir = env::temp_dir().join(format!("budkeeper-test-{}", std::process::id()));
        let path = dir.join("presets.toml");
        let load = || Presets::load_from(path.clone());

        let mut presets = load().unwrap();
        presets.save("A", " Bass \"boost\" ", &[0.3, -1.5]).unwrap();
        presets.save("B", "Other", &[1.0]).unwrap();
        assert!(presets.save("A", "  ", &[0.0]).is_err());

        let mut presets = load().unwrap();
        assert_eq!(presets.names("A"), ["Bass \"boost\""]);
        assert_eq!(presets.get("A", "Bass \"boost\""), Some(vec![0.3, -1.5]));
        assert!(presets.matches("A", "Bass \"boost\"", &[0.3, -1.5]));
        assert!(!presets.matches("A", "Bass \"boost\"", &[0.3, -1.6]));
        assert!(fs::read_to_string(&path).unwrap().contains("[0.3, -1.5]"));
        presets.delete("A", "Bass \"boost\"").unwrap();
        assert!(presets.delete("A", "Bass \"boost\"").is_err());
        assert!(load().unwrap().names("A").is_empty());
        assert_eq!(load().unwrap().names("B"), ["Other"]);

        // Whole numbers, as someone might type them.
        fs::write(&path, "[A]\nFlat = [0, 1]\n").unwrap();
        assert_eq!(load().unwrap().get("A", "Flat"), Some(vec![0.0, 1.0]));
        fs::write(&path, "oops").unwrap();
        assert!(load().is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "oops");
        fs::remove_dir_all(dir).unwrap();
    }
}
