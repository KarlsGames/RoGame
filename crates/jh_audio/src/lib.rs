//! Optional local sounds. Missing assets leave the game silent.

use kira::{
    AudioManager, Decibels, Tween,
    sound::static_sound::{StaticSoundData, StaticSoundHandle},
};
use std::{path::Path, time::Duration};

const CUE_VOLUME: Decibels = Decibels(-8.0);
const TELEGRAPH_VOLUME: Decibels = Decibels(-4.0);
const HIT_VOLUME: Decibels = Decibels(24.0);

#[derive(Clone, Copy, Debug)]
pub enum Cue {
    Telegraph,
    Dodge,
    FaultTime,
    Parry,
    Hurt,
    PropBreak,
    Collapse,
    Explosion,
    Finisher,
}

fn cue_ready(last: Option<u32>, frame: u32) -> bool {
    last.is_none_or(|last| frame.wrapping_sub(last) >= 3)
}

pub struct Audio {
    manager: AudioManager,
    bgm: Option<StaticSoundHandle>,
    slow_music: bool,
    cues: [Option<StaticSoundData>; 9],
    last_cue: [Option<u32>; 9],
    hit: Option<StaticSoundData>,
    tones: [Option<StaticSoundData>; 5],
    last_pickup: u32,
    note: usize,
}

impl Audio {
    pub fn load(dir: &Path) -> Option<Self> {
        let load = |name: &str| {
            let path = dir.join(name);
            if !path.is_file() {
                return None;
            }
            StaticSoundData::from_file(&path)
                .inspect_err(|err| tracing::warn!(?path, %err, "cannot load sound"))
                .ok()
        };
        let hit = load("hit.wav");
        let bgm = load("bgm.wav");
        let tones = ["A5.wav", "C6.wav", "D6.wav", "E6.wav", "G6.wav"].map(load);
        let cues = [
            "sfx/telegraph.wav",
            "sfx/dodge.wav",
            "sfx/fault_time.wav",
            "sfx/parry.wav",
            "sfx/hurt.wav",
            "sfx/prop_break.wav",
            "sfx/collapse.wav",
            "sfx/explosion.wav",
            "sfx/finisher.wav",
        ]
        .map(load);
        if hit.is_none() && bgm.is_none() && tones.iter().chain(&cues).all(Option::is_none) {
            return None;
        }
        let mut manager = AudioManager::new(Default::default())
            .inspect_err(|err| tracing::warn!(%err, "audio unavailable"))
            .ok()?;
        let bgm = bgm.and_then(|track| {
            manager
                .play(track.loop_region(..))
                .inspect_err(|err| tracing::warn!(%err, "cannot start background music"))
                .ok()
        });
        Some(Self {
            manager,
            bgm,
            slow_music: false,
            cues,
            last_cue: [None; 9],
            hit,
            tones,
            last_pickup: 0,
            note: 0,
        })
    }

    pub fn play_cue(&mut self, cue: Cue, frame: u32) {
        let index = cue as usize;
        if let Some(sound) = &self.cues[index]
            && cue_ready(self.last_cue[index], frame)
        {
            let volume = if matches!(cue, Cue::Telegraph) {
                TELEGRAPH_VOLUME
            } else {
                CUE_VOLUME
            };
            match self.manager.play(sound.volume(volume)) {
                Ok(_) => self.last_cue[index] = Some(frame),
                Err(err) => tracing::warn!(?cue, %err, "cannot play cue"),
            }
        }
    }

    pub fn reset_cues(&mut self) {
        self.last_cue.fill(None);
    }

    pub fn set_slow_music(&mut self, slow: bool) {
        if self.slow_music != slow {
            self.slow_music = slow;
            if let Some(bgm) = &mut self.bgm {
                bgm.set_playback_rate(
                    if slow { 0.65 } else { 1.0 },
                    Tween {
                        duration: Duration::from_millis(if slow { 60 } else { 180 }),
                        ..Default::default()
                    },
                );
            }
        }
    }

    pub fn pickup(&mut self, frame: u32) {
        if frame.wrapping_sub(self.last_pickup) > 60 {
            self.note = 0;
        }
        if let Some(tone) = &self.tones[self.note]
            && let Err(err) = self.manager.play(tone.clone())
        {
            tracing::warn!(%err,"cannot play pickup");
        }
        self.last_pickup = frame;
        self.note = (self.note + 1) % self.tones.len();
    }

    pub fn hit(&mut self) {
        if let Some(hit) = &self.hit {
            let rate = rand::random_range(0.94_f64..=1.06);
            if let Err(err) = self
                .manager
                .play(hit.playback_rate(rate).volume(HIT_VOLUME))
            {
                tracing::warn!(%err, "cannot play hit");
            }
        }
    }
}

#[test]
fn missing_assets_disable_audio() {
    assert!(Audio::load(Path::new(file!())).is_none());
}

#[test]
fn cue_cooldown_is_three_frames() {
    assert!(cue_ready(None, 0));
    for frame in 10..13 {
        assert!(!cue_ready(Some(10), frame));
    }
    assert!(cue_ready(Some(10), 13));
}
