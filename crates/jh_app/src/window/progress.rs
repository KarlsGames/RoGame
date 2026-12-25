use jh_core::model::GameContent;
use jh_sim::{MapSnapshot, Medal, Sim};
use std::{fs, io, path::PathBuf};

#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(super) struct Progress {
    souls: u32,
    #[serde(default)]
    shards: u32,
    won: bool,
    #[serde(default)]
    best: Vec<Option<u8>>,
    #[serde(skip)]
    path: Option<PathBuf>,
}

impl Progress {
    pub fn load() -> Self {
        let Some(root) = std::env::var_os("LOCALAPPDATA").or_else(|| std::env::var_os("HOME"))
        else {
            return Self::default();
        };
        let path = PathBuf::from(root).join("JinjoHyakki/crests.ron");
        let mut progress = match fs::read_to_string(&path) {
            Ok(text) => match ron::from_str::<Self>(&text) {
                Ok(p) => p,
                Err(err) => {
                    eprintln!("Invalid progress, leaving save intact: {err}");
                    return Self::default();
                }
            },
            Err(err) if err.kind() == io::ErrorKind::NotFound => Self::default(),
            Err(err) => {
                eprintln!("Cannot read progress: {err}");
                return Self::default();
            }
        };
        progress.path = Some(path);
        progress
    }

    pub fn map(&self, content: &GameContent) -> MapSnapshot {
        let best = std::array::from_fn(|wave| {
            self.best
                .get(wave)
                .copied()
                .flatten()
                .and_then(Medal::from_index)
        });
        let mut unlocked = [true, false, false];
        let mut preceding_end = 0;
        for (act, unlocked) in unlocked.iter_mut().enumerate().skip(1) {
            let Some(previous) = content.acts.get(act - 1) else {
                break;
            };
            preceding_end += previous.waves.len();
            *unlocked = content.acts.get(act).is_some()
                && (self.won
                    || preceding_end
                        .checked_sub(1)
                        .and_then(|index| best.get(index))
                        .is_some_and(Option::is_some));
        }
        MapSnapshot {
            selected: 0,
            unlocked,
            best,
            shards: self.shards(),
        }
    }

    pub fn apply(&self, sim: &mut Sim) {
        sim.asura_unlocked = self.won;
        sim.crest_level = (self.souls / 10).min(5) as u8;
        let bonus = i32::from(sim.crest_level) * 5 + if self.won { 10 } else { 0 };
        if let Some(p) = sim.player_mut() {
            p.max_hp += bonus;
            p.hp = p.max_hp;
        }
    }

    pub fn shards(&self) -> u32 {
        self.shards
    }

    pub fn best_medals(&self) -> &[Option<u8>] {
        &self.best
    }

    fn record_medals(&mut self, medals: &[Option<Medal>]) {
        for (wave, medal) in medals.iter().enumerate() {
            let Some(medal) = medal else { continue };
            if self.best_medals().get(wave).copied().flatten() < Some(medal.index()) {
                if wave >= self.best.len() {
                    self.best.resize(wave + 1, None);
                }
                self.best[wave] = Some(medal.index());
            }
        }
    }

    pub fn finish(&mut self, sim: &Sim) {
        self.souls = self.souls.saturating_add(sim.economy.soulfire);
        self.won |= sim.full_campaign_won();
        self.shards = self.shards().saturating_add(sim.shards);
        self.record_medals(sim.run_medals());
        if let Some(path) = &self.path
            && let Err(err) = self.save(path)
        {
            eprintln!("Cannot save progress: {err}");
        }
    }

    fn save(&self, path: &std::path::Path) -> anyhow::Result<()> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
        fs::write(&tmp, ron::to_string(self)?)?;
        fs::rename(tmp, path)?;
        Ok(())
    }
}

#[test]
fn progress_survives_restart() {
    let path = std::env::temp_dir().join(format!("jh-test-{}.ron", std::process::id()));
    Progress {
        souls: 52,
        shards: 3,
        won: true,
        best: vec![Some(Medal::Steel.index())],
        path: None,
    }
    .save(&path)
    .unwrap();
    let saved: Progress = ron::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert!(saved.won && saved.souls == 52);
    assert_eq!(saved.shards(), 3);
    assert_eq!(saved.best_medals(), &[Some(Medal::Steel.index())]);
    fs::remove_file(path).unwrap();
}

#[test]
fn old_progress_loads_without_medals() {
    let old: Progress = ron::from_str("(souls:52,won:true)").unwrap();
    assert!(old.won && old.souls == 52);
    assert!(old.best_medals().is_empty());
    assert_eq!(old.shards(), 0);
}

#[test]
fn best_medals_merge_by_wave_and_keep_awards_from_partial_runs() {
    let mut p = Progress::default();
    p.record_medals(&[
        Some(Medal::Gold),
        Some(Medal::Bronze),
        None,
        Some(Medal::Gravel),
    ]);
    p.record_medals(&[Some(Medal::Steel), Some(Medal::Pure), None, None]);
    assert_eq!(p.best_medals(), &[Some(3), Some(5), None, Some(0)]);
}

#[test]
fn overview_unlocks_by_previous_final_medal_or_legacy_victory() {
    let content = jh_core::loader::load_content(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/data"),
    )
    .unwrap();
    let mut p = Progress::default();
    assert!(!p.map(&content).cycle());
    p.best = vec![None; 13];
    p.best[2] = Some(5);
    assert_eq!(p.map(&content).unlocked, [true, false, false]);
    p.best[8] = Some(0);
    let mut map = p.map(&content);
    assert_eq!(map.unlocked, [true, false, true]);
    assert!(map.cycle());
    assert_eq!(map.selected, 2);
    assert!(map.cycle());
    assert_eq!(map.selected, 0);
    p.best[3] = Some(0);
    assert_eq!(p.map(&content).unlocked, [true; 3]);
    let legacy: Progress = ron::from_str("(souls:0,won:true)").unwrap();
    assert_eq!(legacy.map(&content).unlocked, [true; 3]);
}

#[test]
fn chapter_victory_saves_shards_without_unlocking_asura() {
    let content = jh_core::loader::load_content(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/data"),
    )
    .unwrap();
    for act in 0..3 {
        let mut sim = Sim::new(content.clone(), jh_core::rng::RunSeed(1));
        assert!(sim.start_at_act(act));
        sim.victory = true;
        sim.shards = 3;
        let mut progress = Progress::default();
        progress.finish(&sim);
        assert_eq!(progress.shards(), 3);
        assert_eq!(progress.won, act == 0);
    }
}
