//! Lobby actions emit cues as they happen. Battle cues compare the two ends of a visible frame.

use super::antics::Secret;
use super::{Art, Banner, Blow, Burst, FINISH, Fight, KICK, Phase, Pose, RAY, STAR, Thumb, side_of};
use crate::arena::Theme;
use crate::sound::effects::Sample;

type Clip = &'static [u8];

#[cfg(not(target_arch = "wasm32"))]
macro_rules! clip {
    ($name:expr) => {
        crate::sound::pcm::arena($name) as Clip
    };
}

#[cfg(target_arch = "wasm32")]
macro_rules! clip {
    ($name:expr) => {
        &[] as Clip
    };
}

macro_rules! voice {
    ($side:expr, $line:expr) => {
        [clip!(concat!("blue-", $line)), clip!(concat!("red-", $line))][$side]
    };
}

pub fn ambience(theme: Theme) -> Sample {
    if theme == Theme::Atlantis {
        return Sample::new(clip!("atlantis"), 0.0, 0.32, 1.0).looping();
    }
    Sample::new(clip!("murmur"), 0.0, 0.32, 1.0).looping()
}

#[derive(Clone, Copy)]
pub(super) enum Cue {
    Startled(usize),
    Laugh(usize),
    Dazed(usize),
    Yelp(usize),
    Banter(usize),
    Hop,
    Land,
    Shuffle,
    Spin,
    Dizzy,
    Launch,
    Chute,
    Dash,
    HighFive,
    Step,
    Clap,
    Party,
    Pet,
    Toss,
    Chomp,
    Crunch,
    Burp,
    Escape,
    Scurry,
    Plunge,
    Judge(Thumb),
    Shades,
    Spring,
    Fall,
    Coin(usize),
    Jackpot,
    Wave,
    Splat,
    Sputter(usize),
    Switch,
    Crash,
    Light,
    Star,
    Hatch,
    Poof,
    Squeak,
    Quack,
    Secret(Secret),
}

macro_rules! battle_voice {
    ($theme:expr, $side:expr, $standard:literal, $reef:literal) => {
        if $theme == Theme::Atlantis {
            voice!($side, concat!("reef-", $reef))
        } else {
            voice!($side, $standard)
        }
    };
}

fn reaction(theme: Theme, side: usize) -> Clip {
    match theme {
        Theme::Gladiators => voice!(side, "gladiator"),
        Theme::Atlantis => voice!(side, "reef"),
        Theme::Pirates => voice!(side, "pirate"),
        Theme::Samurai => voice!(side, "samurai"),
        Theme::Space => voice!(side, "space"),
        Theme::Western => voice!(side, "western"),
    }
}

macro_rules! emote {
    ($theme:expr, $side:expr, $line:literal) => {
        match $theme {
            Theme::Gladiators => voice!($side, $line),
            Theme::Atlantis => voice!($side, concat!("reef-", $line)),
            Theme::Pirates => voice!($side, concat!("pirate-", $line)),
            Theme::Samurai => voice!($side, concat!("samurai-", $line)),
            Theme::Space => voice!($side, concat!("space-", $line)),
            Theme::Western => voice!($side, concat!("western-", $line)),
        }
    };
}

macro_rules! themed {
    ($theme:expr, $sound:literal) => {
        match $theme {
            Theme::Gladiators => clip!(concat!("gladiator-", $sound)),
            Theme::Pirates | Theme::Atlantis => clip!(concat!("pirate-", $sound)),
            Theme::Samurai => clip!(concat!("samurai-", $sound)),
            Theme::Space => clip!(concat!("space-", $sound)),
            Theme::Western => clip!(concat!("western-", $sound)),
        }
    };
}

#[derive(Default)]
struct Rotation(u8);

impl Rotation {
    fn pick<const N: usize>(&mut self, bank: [Clip; N]) -> Clip {
        const { assert!(N > 0 && N <= u8::MAX as usize) }
        let clip = bank[self.0 as usize];
        self.0 = (self.0 + 1) % N as u8;
        clip
    }
}

/// Each sound advances independently, so intervening clicks never reset a sequence.
#[derive(Default)]
pub(super) struct Takes {
    laughs: [Rotation; 2],
    replies: [Rotation; 2],
    hops: Rotation,
    landings: Rotation,
    shuffles: Rotation,
    spins: Rotation,
    dizzy: Rotation,
    launches: Rotation,
    chutes: Rotation,
    dashes: Rotation,
    high_fives: Rotation,
    steps: Rotation,
    claps: Rotation,
    pets: Rotation,
    bites: Rotation,
    burps: Rotation,
    throws: Rotation,
    runs: Rotation,
    rulings: Rotation,
    approvals: Rotation,
    denials: Rotation,
    springs: Rotation,
    coins: Rotation,
    jackpots: Rotation,
    waves: Rotation,
    splats: Rotation,
    switches: Rotation,
    crashes: Rotation,
    lights: Rotation,
    stars: Rotation,
    hatches: Rotation,
    squeaks: Rotation,
    quacks: Rotation,
}

impl Takes {
    pub(super) fn sample(&mut self, cue: Cue, theme: Theme, x: f32) -> Sample {
        let (pcm, gain, pitch) = match cue {
            Cue::Startled(side) => (reaction(theme, side), 0.70, 1.0),
            Cue::Laugh(side) => {
                let laugh = self.laughs[side].pick([emote!(theme, side, "laugh"), emote!(theme, side, "chuckle")]);
                (laugh, 0.63, 1.0)
            }
            Cue::Dazed(side) => (emote!(theme, side, "dizzy"), 0.64, 1.0),
            Cue::Yelp(side) => (emote!(theme, side, "yelp"), 0.68, 1.0),
            Cue::Banter(side) => {
                let reply = self.replies[side].pick([
                    emote!(theme, side, "reply"),
                    emote!(theme, side, "scoff"),
                    emote!(theme, side, "laugh"),
                    reaction(theme, side),
                ]);
                (reply, 0.36, 1.0)
            }
            Cue::Hop => (self.hops.pick([clip!("hop"), themed!(theme, "jump"), clip!("bounce")]), 0.41, 1.0),
            Cue::Land => {
                let sound = match theme {
                    Theme::Gladiators => clip!("land"),
                    Theme::Atlantis => clip!("bubbles"),
                    Theme::Pirates => clip!("deck"),
                    Theme::Samurai => clip!("tatami"),
                    Theme::Space => clip!("hull"),
                    Theme::Western => clip!("spurs"),
                };
                (self.landings.pick([sound, themed!(theme, "landing")]), 0.44, 1.2)
            }
            Cue::Shuffle => (self.shuffles.pick([clip!("shuffle"), clip!("slide"), clip!("glide")]), 0.62, 1.0),
            Cue::Spin => (self.spins.pick([clip!("spin"), clip!("whirl"), clip!("swish")]), 0.58, 1.0),
            Cue::Dizzy => (self.dizzy.pick([clip!("dizzy"), themed!(theme, "daze"), clip!("chirps")]), 0.45, 1.0),
            Cue::Launch => (self.launches.pick([clip!("launch"), clip!("blast")]), 0.72, 1.0),
            Cue::Chute => (self.chutes.pick([clip!("chute"), clip!("canopy")]), 0.60, 1.0),
            Cue::Dash => (self.dashes.pick([clip!("dash"), clip!("sprint")]), 0.62, 1.0),
            Cue::HighFive => (self.high_fives.pick([clip!("high-five"), clip!("smack")]), 0.86, 1.0),
            Cue::Step => (self.steps.pick([clip!("step"), clip!("heel"), clip!("stomp")]), 0.52, 1.0),
            Cue::Clap => (self.claps.pick([clip!("clap"), clip!("snap"), clip!("palms")]), 0.52, 1.0),
            Cue::Party => (clip!("party"), 0.70, 1.0),
            Cue::Pet => {
                let pet = match theme {
                    Theme::Gladiators => clip!("purr"),
                    Theme::Atlantis => clip!("splash"),
                    Theme::Pirates => clip!("bubbles"),
                    Theme::Samurai => clip!("dragon"),
                    Theme::Space => clip!("alien"),
                    Theme::Western => clip!("croc"),
                };
                (self.pets.pick([pet, themed!(theme, "nuzzle")]), 0.75, 1.0)
            }
            Cue::Toss => (self.throws.pick([clip!("toss"), clip!("lob"), clip!("fling")]), 0.58, 1.0),
            Cue::Chomp => (self.bites.pick([clip!("chomp"), themed!(theme, "bite")]), 0.68, 1.0),
            Cue::Crunch => (clip!("crunch"), 0.68, 1.0),
            Cue::Burp => (self.burps.pick([clip!("burp"), themed!(theme, "belch")]), 0.56, 1.0),
            Cue::Escape => {
                let sound = match theme {
                    Theme::Gladiators => clip!("roar"),
                    Theme::Pirates | Theme::Atlantis => clip!("pirate-breach"),
                    Theme::Samurai => clip!("samurai-breach"),
                    Theme::Space => clip!("space-breach"),
                    Theme::Western => clip!("western-breach"),
                };
                (sound, 0.54, 1.15)
            }
            Cue::Scurry => (self.runs.pick([clip!("scurry"), clip!("stampede")]), 0.60, 1.0),
            Cue::Plunge if theme == Theme::Gladiators => (clip!("boom"), 0.46, 1.25),
            Cue::Plunge => (clip!("splash"), 0.68, 1.2),
            Cue::Judge(Thumb::Up) => (self.approvals.pick([themed!(theme, "approve"), clip!("gong")]), 0.55, 1.25),
            Cue::Judge(Thumb::Down) => (self.denials.pick([themed!(theme, "deny"), clip!("reject")]), 0.60, 1.0),
            Cue::Judge(_) => {
                let sound = match theme {
                    Theme::Gladiators => clip!("gavel"),
                    Theme::Pirates | Theme::Atlantis => clip!("pirate-judge"),
                    Theme::Samurai => clip!("samurai-judge"),
                    Theme::Space => clip!("space-judge"),
                    Theme::Western => clip!("western-judge"),
                };
                (self.rulings.pick([sound, clip!("mallet")]), 0.73, 1.0)
            }
            Cue::Shades => (clip!("shades"), 0.62, 1.0),
            Cue::Spring => (self.springs.pick([clip!("spring"), clip!("twang"), clip!("wobble")]), 0.58, 1.0),
            Cue::Fall => (clip!("fall"), 0.53, 1.0),
            Cue::Coin(side) => {
                let sound = match theme {
                    Theme::Gladiators => clip!("coin"),
                    Theme::Pirates | Theme::Atlantis => clip!("doubloon"),
                    Theme::Samurai => clip!("koban"),
                    Theme::Space => clip!("credit"),
                    Theme::Western => clip!("dollar"),
                };
                (self.coins.pick([sound, clip!("flip")]), 0.51, 1.0 + side as f32 * 0.15)
            }
            Cue::Jackpot => {
                let payout = match theme {
                    Theme::Gladiators => clip!("payout"),
                    Theme::Pirates | Theme::Atlantis => clip!("pirate-jackpot"),
                    Theme::Samurai => clip!("samurai-jackpot"),
                    Theme::Space => clip!("space-jackpot"),
                    Theme::Western => clip!("western-jackpot"),
                };
                (self.jackpots.pick([clip!("jackpot"), payout]), 0.63, 1.0)
            }
            Cue::Wave => (self.waves.pick([clip!("cheer"), clip!("whistles"), clip!("whoops")]), 0.49, 1.15),
            Cue::Splat => (self.splats.pick([clip!("splat"), clip!("squish"), clip!("squash")]), 0.74, 1.0),
            Cue::Sputter(side) => (emote!(theme, side, "sputter"), 0.56, 1.0),
            Cue::Switch => (self.switches.pick([clip!("tick"), clip!("breaker")]), 0.90, 0.85),
            Cue::Crash => (self.crashes.pick([clip!("crash"), themed!(theme, "crash")]), 0.56, 1.0),
            Cue::Light => (self.lights.pick([clip!("light"), clip!("spark")]), 0.56, 1.0),
            Cue::Star => {
                let sound = match theme {
                    Theme::Gladiators => clip!("star"),
                    Theme::Pirates | Theme::Atlantis => clip!("pirate-sky"),
                    Theme::Samurai => clip!("samurai-sky"),
                    Theme::Space => clip!("space-sky"),
                    Theme::Western => clip!("western-sky"),
                };
                (self.stars.pick([sound, clip!("glint"), clip!("comet")]), 0.68, 1.0)
            }
            Cue::Hatch => (self.hatches.pick([clip!("hatch"), clip!("egg"), clip!("pop")]), 0.60, 1.0),
            Cue::Poof => (clip!("poof"), 0.43, 1.0),
            Cue::Squeak => {
                let squeak = self.squeaks.pick([clip!("squeak"), clip!("rubber"), clip!("squeal"), clip!("peep"), clip!("squeeze")]);
                (squeak, 0.54, 1.0)
            }
            Cue::Quack => {
                let quack = self.quacks.pick([
                    clip!("quack"), clip!("mallard"), clip!("duckling"), clip!("honk"), clip!("drake"), clip!("chatter"), clip!("squawk"),
                ]);
                (quack, 0.62, 1.0)
            }
            Cue::Secret(secret) => {
                let sound = match secret {
                    Secret::Star => clip!("shimmer"),
                    Secret::Pair => clip!("bonus"),
                    Secret::Pet => clip!("ripple"),
                    Secret::Escape => clip!("unlock"),
                    Secret::Shades => clip!("fizz"),
                    Secret::Letters => clip!("prize"),
                    Secret::Tokens => clip!("treasure"),
                    Secret::Dark => clip!("flash"),
                    Secret::Duck => clip!("blip"),
                };
                (sound, 0.65, 1.3)
            }
        };
        Sample::new(pcm, x / 320.0, gain, pitch)
    }
}

pub struct Frame {
    banner: Option<Banner>,
    thumb: Thumb,
    airborne: [bool; 2],
    move_time: Option<f32>,
    landed: usize,
    since: f32,
    finish_landed: usize,
}

impl Frame {
    pub fn capture(fight: &Fight) -> Self {
        Self {
            banner: fight.banner().map(|(banner, _)| banner),
            thumb: fight.thumb(),
            airborne: fight.fighters.each_ref().map(|f| f.lift > 0.0),
            move_time: fight.act.as_ref().map(|act| act.t),
            landed: fight.act.as_ref().map_or(0, |act| act.landed),
            since: fight.since,
            finish_landed: fight.finish_landed,
        }
    }

    pub fn play(self, fight: &Fight, theme: Theme, wet: bool, mut emit: impl FnMut(Sample)) {
        let mut play = |clip, pan, gain, pitch| emit(Sample::new(clip, pan, gain, pitch));
        let banner = fight.banner().map(|(banner, _)| banner);
        if banner != self.banner
            && let Some(banner) = banner
        {
            let call = match banner {
                Banner::Versus => clip!("ready"),
                Banner::Fight => clip!("fight"),
                Banner::Finish => clip!("finish"),
                Banner::Pit => {
                    if wet {
                        clip!("splash")
                    } else {
                        clip!("roar")
                    }
                }
                Banner::Victory => clip!("victory"),
                Banner::Spared => clip!("spared"),
                Banner::NoContest => clip!("no-contest"),
            };
            play(call, 0.0, 0.9, 1.0);
            match banner {
                Banner::Spared | Banner::Victory => play(clip!("cheer"), 0.0, 1.0, 1.0),
                Banner::NoContest => play(clip!("boo"), 0.0, 0.9, 1.0),
                Banner::Pit => play(clip!("land"), 0.0, 0.7, 0.75),
                _ => {}
            }
        }
        match fight.phase {
            Phase::Entering => {
                for (side, fighter) in fight.fighters.iter().enumerate() {
                    if self.airborne[side] && fighter.lift == 0.0 {
                        play(clip!("land"), side_of(side) * 0.55, 0.8, if side == 0 { 1.05 } else { 0.9 });
                    }
                }
            }
            Phase::Judgement(_) if self.thumb == Thumb::Sideways && self.thumb != fight.thumb() => {
                play(clip!("gong"), 0.0, 0.9, 1.0);
                if fight.thumb() == Thumb::Down {
                    play(clip!("boo"), 0.0, 0.9, 1.0);
                }
            }
            Phase::Fighting => self.spar(fight, theme, &mut play),
            // Still mode jumps straight to the result banner, skipping the blows.
            Phase::Finale(winner) if !fight.is_over() => {
                let pan = side_of(winner) * 0.35;
                if self.since < 1.15 && fight.since >= 1.15 {
                    play(battle_voice!(theme, winner, "last", "sputter"), pan, 0.95, 1.0);
                    play(clip!("charge"), pan, 0.75, 1.0);
                }
                for i in self.finish_landed..fight.finish_landed {
                    let blow = FINISH.blows[i];
                    impact(blow, -pan, i, 1.0, &mut play);
                    if blow.at == KICK {
                        play(clip!("boom"), 0.0, 0.72, 1.0);
                        play(clip!("gasp"), 0.0, 1.0, 1.0);
                    }
                }
                if self.since < STAR.0 && fight.since >= STAR.0 {
                    play(clip!("star"), -pan, 0.9, 1.0);
                }
            }
            _ => {}
        }
    }

    fn spar(&self, fight: &Fight, theme: Theme, play: &mut impl FnMut(Clip, f32, f32, f32)) {
        let Some(act) = &fight.act else { return };
        let side = act.who;
        let pan = side_of(side) * 0.35;
        for (i, fighter) in fight.fighters.iter().enumerate() {
            if self.airborne[i] && fighter.lift == 0.0 {
                match fighter.pose {
                    Pose::Land if act.art.is_mutual() => play(clip!("skid"), fighter.x / 320.0, 0.42, 1.0),
                    Pose::Land => play(clip!("step"), fighter.x / 320.0, 0.48, 1.0),
                    Pose::Down => play(clip!("tumble"), fighter.x / 320.0, 0.65, 0.95),
                    _ => {}
                }
            }
        }
        if self.move_time.is_none() {
            let sound = match act.art {
                Art::Skyfall => battle_voice!(theme, side, "thunder", "laugh"),
                Art::Uppercut => battle_voice!(theme, side, "inferno", "sputter"),
                Art::Flurry => battle_voice!(theme, side, "flurry", "chuckle"),
                Art::Beam => battle_voice!(theme, side, "cannon", "reply"),
                Art::Rave => battle_voice!(theme, side, "cyclone", "dizzy"),
                Art::Sever => battle_voice!(theme, side, "splitter", "scoff"),
                Art::Stumble => [battle_voice!(theme, side, "hurt", "yelp"), battle_voice!(theme, side, "dizzy", "dizzy")][fight.seed as usize % 2],
                Art::Heal => clip!("shades"),
                Art::Charge | Art::Struggle => clip!("charge"),
                Art::Blitz => clip!("zip"),
                Art::Combo => clip!("rush"),
                Art::Cut | Art::Clash => clip!("dash"),
            };
            let source = if act.art.is_mutual() { 0.0 } else { pan };
            play(sound, source, 0.9, 1.0);
            match act.art {
                Art::Combo if fight.seed.is_multiple_of(3) => play(battle_voice!(theme, side, "attack", "sputter"), pan, 0.9, 1.0),
                Art::Charge if !fight.deliberating => play(battle_voice!(theme, side, "charge", "reply"), pan, 0.85, 1.0),
                _ => {}
            }
        }
        if matches!(act.art, Art::Struggle | Art::Beam)
            && self.move_time.is_some_and(|old| old < RAY.0 && act.t >= RAY.0)
        {
            play(clip!("beam"), 0.0, 0.7, 1.0);
        }
        for hit in self.landed..act.landed {
            let blow = act.art.moves().blows[hit];
            let target = match act.art {
                Art::Blitz if !blow.heavy => fight.streaks.last().map_or(0.0, |s| s.to.0 / 200.0),
                Art::Struggle => fight.meeting() / 140.0,
                Art::Clash | Art::Blitz => 0.0,
                _ => -pan,
            };
            let pitches = [1.0, 1.13, 0.94, 1.06];
            let pitch = pitches[(hit + (fight.seed & 3) as usize) % pitches.len()];
            if act.art == Art::Clash && blow.heavy {
                play(clip!("crash"), target, 0.72, pitch);
            } else if act.art == Art::Clash {
                let clang = [clip!("steel"), clip!("parry"), clip!("guard")][hit % 3];
                play(clang, target, 0.62, pitch);
            } else if act.blocked && !act.art.is_technique() {
                play(clip!("block"), target, if blow.heavy { 0.9 } else { 0.62 }, pitch);
            } else if !blow.heavy && matches!(act.art, Art::Struggle | Art::Beam) {
                let pulse = [clip!("pulse"), clip!("zap"), clip!("plasma")][hit % 3];
                play(pulse, target, 0.43, 1.45 * pitch);
            } else if act.art == Art::Blitz && !blow.heavy {
                play(light_hit(hit), target, 0.52, 1.35 * pitch);
            } else {
                impact(blow, target, hit, pitch, play);
                if blow.heavy && (act.art.is_technique() || act.art.is_mutual()) {
                    play(clip!("applause"), 0.0, 0.9, pitch);
                } else if act.art == Art::Combo && blow.heavy && fight.seed.is_multiple_of(4) {
                    play(battle_voice!(theme, 1 - side, "hurt", "yelp"), target, 0.85, 1.0);
                }
            }
        }
    }
}

fn light_hit(hit: usize) -> Clip {
    let hits = [clip!("hit"), clip!("jab"), clip!("strike"), clip!("body"), clip!("knuckle"), clip!("chop"), clip!("whack")];
    hits[hit % hits.len()]
}

fn impact(blow: Blow, pan: f32, hit: usize, pitch: f32, play: &mut impl FnMut(Clip, f32, f32, f32)) {
    let clip = match blow.burst {
        Burst::Bolt => clip!("bolt"),
        Burst::Fire => clip!("fire"),
        Burst::Dust => clip!("boom"),
        Burst::Slash => [clip!("slash"), clip!("slice"), clip!("draw")][hit % 3],
        Burst::Spark if blow.heavy && hit > 0 => clip!("smash"),
        Burst::Spark if blow.heavy => clip!("heavy"),
        Burst::Spark => light_hit(hit),
    };
    play(clip, pan, 0.8, pitch);
    if blow.burst == Burst::Slash || blow.burst == Burst::Bolt {
        let body = if blow.heavy { clip!("heavy") } else { clip!("strike") };
        play(body, pan, 0.65, pitch);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arena::fight::{Activity, Bout, Corner, Prop, Ruling};
    use std::collections::HashSet;

    fn lobby(fight: &mut Fight, frames: usize) -> Vec<Clip> {
        lobby_in(fight, frames, Theme::Gladiators)
    }

    fn lobby_in(fight: &mut Fight, frames: usize, theme: Theme) -> Vec<Clip> {
        let mut activity = [Activity::default(), Activity::default()];
        let bout = Bout { corners: [Corner::Arriving; 2], ruling: Ruling::None };
        let mut clips = Vec::new();
        for _ in 0..frames {
            fight.advance(1.0 / 30.0, bout, activity.each_mut());
            clips.extend(fight.lobby_sounds(theme).map(|s| s.pcm));
        }
        clips
    }

    fn click(fight: &mut Fight, prop: Prop) {
        fight.click(prop, 90.0, 30.0, Theme::Gladiators).unwrap();
    }

    #[test]
    fn atlantis_uses_creature_calls_for_both_attackers() {
        for side in 0..2 {
            let mut fight = Fight::new(3);
            fight.go_to(Phase::Fighting);
            let before = Frame::capture(&fight);
            fight.begin(Art::Beam, side, false);
            let mut clips = Vec::new();
            before.play(&fight, Theme::Atlantis, true, |sample| clips.push(sample.pcm));
            assert!(clips.contains(&voice!(side, "reef-reply")));
            assert!(!clips.contains(&voice!(side, "cannon")));
        }
    }

    #[test]
    fn each_theme_has_two_fighter_reactions_and_its_own_pet() {
        let mut heard = HashSet::new();
        for (theme, _) in Theme::ALL {
            for prop in [Prop::Fighter(0), Prop::Fighter(1), Prop::Beast(0)] {
                let mut fight = Fight::lobby();
                fight.click(prop, 0.0, 0.0, theme).unwrap();
                let sound = fight.lobby_sounds(theme).next().unwrap();
                assert!(heard.insert(sound.pcm), "repeated {theme:?} {prop:?}");
            }
        }
    }

    #[test]
    fn pokes_change_voice_and_interrupt_the_previous_stunt() {
        let mut voices = HashSet::new();
        for side in 0..2 {
            let mut fight = Fight::lobby();
            for _ in 0..4 {
                click(&mut fight, Prop::Fighter(side));
                let sounds = lobby(&mut fight, 1);
                assert!(voices.insert(sounds[0]));
            }
            assert!(fight.click(Prop::Fighter(side), 0.0, 0.0, Theme::Gladiators).is_none());
            assert!(lobby(&mut fight, 8).is_empty());
            assert!(lobby(&mut fight, 6) == [clip!("launch")]);
            let sounds = lobby(&mut fight, 140);
            assert!(sounds.starts_with(&[clip!("star"), clip!("shimmer"), clip!("chute")]));
            assert!(sounds.ends_with(&[clip!("land")]));
            assert_eq!(sounds.len(), 5);
        }
    }

    #[test]
    fn a_muted_throw_stays_muted_but_the_impact_can_be_heard_once() {
        let mut fight = Fight::lobby();
        click(&mut fight, Prop::Crowd);
        drop(fight.lobby_sounds(Theme::Gladiators));
        assert!(lobby(&mut fight, 20).is_empty());
        assert!(lobby(&mut fight, 10) == [clip!("splat")]);
        assert!(lobby(&mut fight, 20) == [clip!("red-sputter")]);
    }

    #[test]
    fn interrupting_a_tomato_hit_cancels_the_sputter() {
        let mut fight = Fight::lobby();
        click(&mut fight, Prop::Crowd);
        assert!(lobby(&mut fight, 30).ends_with(&[clip!("splat")]));
        click(&mut fight, Prop::Fighter(1));
        assert!(lobby(&mut fight, 30) == [clip!("red-gladiator"), clip!("hop"), clip!("land")]);
    }

    #[test]
    fn the_duet_plays_the_high_five_then_ten_dance_beats() {
        let mut fight = Fight::lobby();
        click(&mut fight, Prop::Fighter(1));
        click(&mut fight, Prop::Fighter(0));
        let sounds = lobby(&mut fight, 170);
        let rhythm = [clip!("step"), clip!("clap"), clip!("heel"), clip!("snap"), clip!("stomp"), clip!("palms")];
        let beats = sounds.iter().copied().filter(|s| rhythm.contains(s));
        assert!(sounds.starts_with(&[clip!("red-gladiator"), clip!("hop"), clip!("dash"), clip!("high-five")]));
        assert!(beats.eq(rhythm.into_iter().cycle().take(10)));
        assert!(sounds.ends_with(&[clip!("land")]));
    }

    #[test]
    fn props_have_distinct_delayed_payoffs() {
        let mut fight = Fight::lobby();
        click(&mut fight, Prop::Floor);
        assert!(lobby(&mut fight, 40) == [clip!("hatch"), clip!("squeak")]);
        click(&mut fight, Prop::Duck(1));
        assert!(lobby(&mut fight, 30) == [clip!("quack"), clip!("blip")]);
        for _ in 0..3 {
            click(&mut fight, Prop::Versus);
        }
        assert!(lobby(&mut fight, 95) == [
            clip!("spring"), clip!("twang"), clip!("fall"), clip!("crunch"), clip!("burp"), clip!("prize"), clip!("wobble"),
        ]);
        click(&mut fight, Prop::Lamp);
        assert!(lobby(&mut fight, 100).ends_with(&[clip!("crash"), clip!("light")]));
    }

    #[test]
    fn only_replacing_a_duck_makes_a_poof() {
        let mut fight = Fight::lobby();
        for _ in 0..6 {
            click(&mut fight, Prop::Floor);
            assert_eq!(lobby(&mut fight, 1).len(), 1);
        }
        click(&mut fight, Prop::Floor);
        assert!(lobby(&mut fight, 1) == [clip!("hatch"), clip!("poof")]);
    }

    #[test]
    fn unrelated_clicks_do_not_reset_or_advance_the_duck_voice() {
        let mut fight = Fight::lobby();
        click(&mut fight, Prop::Floor);
        lobby(&mut fight, 40);
        for expected in [
            clip!("quack"), clip!("mallard"), clip!("duckling"), clip!("honk"),
            clip!("drake"), clip!("chatter"), clip!("squawk"), clip!("quack"),
        ] {
            click(&mut fight, Prop::Disc(0));
            lobby(&mut fight, 1);
            click(&mut fight, Prop::Duck(1));
            assert!(lobby(&mut fight, 1)[0] == expected);
        }
    }

    #[test]
    fn each_fighter_has_a_distinct_voice_for_each_stunt_and_reply() {
        let mut heard = HashSet::new();
        for (theme, _) in Theme::ALL {
            for side in 0..2 {
                let mut fight = Fight::lobby();
                for _ in 0..4 {
                    fight.click(Prop::Fighter(side), 0.0, 0.0, theme).unwrap();
                    let clips = lobby_in(&mut fight, 180, theme);
                    assert!(heard.insert(clips[0]), "repeated stunt in {theme:?} for side {side}");
                }
            }
            let replies = lobby_in(&mut Fight::lobby(), 240, theme);
            assert_eq!(replies.len(), 2);
            assert!(replies.into_iter().all(|pcm| heard.insert(pcm)), "repeated banter in {theme:?}");
        }
    }

    #[test]
    fn each_secret_has_its_own_sound_regardless_of_discovery_order() {
        let mut takes = Takes::default();
        let mut unique = HashSet::new();
        for (secret, _) in Secret::ALL {
            let clip = takes.sample(Cue::Secret(secret), Theme::Pirates, 0.0).pcm;
            assert!(unique.insert(clip), "{secret:?} repeated another discovery sound");
            assert!(clip == takes.sample(Cue::Secret(secret), Theme::Pirates, 0.0).pcm);
        }
    }

    #[test]
    fn the_lobby_and_battles_play_at_least_three_hundred_distinct_recordings() {
        use Prop::*;

        let mut heard = HashSet::from([ambience(Theme::Gladiators).pcm]);
        for (theme, _) in Theme::ALL {
            let mut fight = Fight::lobby();
            for (prop, count) in [
                (Fighter(0), 8), (Fighter(1), 8), (Beast(0), 3), (Beast(1), 3), (Judge, 6),
                (Versus, 3), (Disc(0), 6), (Crowd, 3), (Lamp, 2), (Sky, 1), (Floor, 7), (Duck(2), 7),
            ] {
                for i in 0..count {
                    let x = if i % 2 == 0 { -90.0 } else { 90.0 };
                    fight.click(prop, x, 30.0, theme).unwrap();
                    heard.extend(lobby_in(&mut fight, 210, theme));
                }
            }
            for _ in 0..2 {
                for side in 0..2 {
                    fight.click(Fighter(side), 0.0, 0.0, theme).unwrap();
                }
                // Allow the party after the last discovery to finish before the next duet.
                heard.extend(lobby_in(&mut fight, 660, theme));
            }
        }

        for side in 0..2 {
            let moves = [Art::Cut, Art::Combo, Art::Blitz, Art::Clash, Art::Charge, Art::Stumble];
            for art in Art::TECHNIQUES.map(|(art, _)| art).into_iter().chain(moves) {
                let mut fight = Fight::new(3);
                fight.go_to(Phase::Fighting);
                let before = Frame::capture(&fight);
                fight.begin(art, side, art == Art::Cut);
                // Exercise the combo attack call and the stumble's hurt reaction.
                fight.seed = if art == Art::Combo { 3 } else { 2 };
                before.play(&fight, Theme::Gladiators, false, |s| {
                    heard.insert(s.pcm);
                });
                heard.extend(watch(&mut fight, Ruling::Winner(side), false));
            }
        }
        for ruling in [Ruling::Tie, Ruling::NoContest, Ruling::Winner(1)] {
            heard.extend(watch(&mut Fight::new(3), ruling, true));
        }
        assert!(heard.len() >= 300, "only {} distinct recordings", heard.len());
        for pcm in heard {
            assert_eq!(pcm.len() % 2, 0);
            assert!(pcm.chunks_exact(2).any(|pair| i16::from_le_bytes([pair[0], pair[1]]).unsigned_abs() > 1024));
        }
    }

    #[test]
    fn lobby_reactions_play_once_on_impact() {
        let mut fight = Fight::lobby();
        for prop in [Prop::Floor, Prop::Crowd] {
            assert!(fight.click(prop, 120.0, 0.0, crate::arena::Theme::Gladiators).is_some());
        }
        let clicks: Vec<_> = fight.lobby_sounds(Theme::Gladiators).map(|s| s.pcm).collect();
        assert!(clicks == [clip!("hatch"), clip!("cheer"), clip!("toss")]);
        let clips = lobby(&mut fight, 120);
        assert_eq!(clips.len(), 3);
        assert!(clips.contains(&clip!("splat")) && clips.contains(&clip!("squeak")));
        assert!(clips.ends_with(&[clip!("red-sputter")]));
    }

    fn watch(fight: &mut Fight, ruling: Ruling, wet: bool) -> Vec<Clip> {
        let bout = Bout { corners: [Corner::Fighting; 2], ruling };
        let mut activity = [Activity::default(), Activity::default()];
        let mut clips = Vec::new();
        for _ in 0..600 {
            let before = Frame::capture(fight);
            fight.advance(1.0 / 30.0, bout, activity.each_mut());
            before.play(fight, if wet { Theme::Pirates } else { Theme::Gladiators }, wet, |sample| clips.push(sample.pcm));
        }
        clips
    }

    #[test]
    fn the_crowd_reacts_once_per_decision_and_replay_skips_the_judge() {
        let mut fight = Fight::new(5);
        let clips = watch(&mut fight, Ruling::Winner(1), false);
        for cue in [
            clip!("ready"),
            clip!("fight"),
            clip!("gong"),
            clip!("boo"),
            clip!("finish"),
            clip!("red-last"),
            clip!("gasp"),
            clip!("roar"),
            clip!("victory"),
            clip!("cheer"),
        ] {
            assert_eq!(clips.iter().filter(|&&clip| clip == cue).count(), 1);
        }
        fight.replay();
        let replay = watch(&mut fight, Ruling::Winner(1), true);
        assert!(replay.starts_with(&[clip!("finish"), clip!("red-last")]));
        assert!(replay.contains(&clip!("splash")) && !replay.contains(&clip!("roar")));
        assert!(replay.ends_with(&[clip!("victory"), clip!("cheer")]));
        assert!(!replay.contains(&clip!("boo")));
    }

    #[test]
    fn a_tie_gets_cheers_and_no_contest_gets_boos() {
        let tie = watch(&mut Fight::new(3), Ruling::Tie, false);
        assert!(tie.ends_with(&[clip!("spared"), clip!("cheer")]));
        assert!(!tie.contains(&clip!("boo")));
        let cancelled = watch(&mut Fight::new(3), Ruling::NoContest, false);
        assert!(cancelled.ends_with(&[clip!("no-contest"), clip!("boo")]));
        assert!(!cancelled.contains(&clip!("cheer")));
    }

    #[test]
    fn a_static_result_does_not_play_skipped_blows() {
        let mut fight = Fight::new(3);
        let before = Frame::capture(&fight);
        fight.still(Bout { corners: [Corner::Done; 2], ruling: Ruling::Winner(0) });
        let mut clips = Vec::new();
        before.play(&fight, Theme::Gladiators, false, |sample| clips.push(sample.pcm));
        assert!(clips == [clip!("victory"), clip!("cheer")]);
        Frame::capture(&fight).play(&fight, Theme::Gladiators, false, |_| panic!("repeated the result"));
    }

    #[test]
    fn each_fighter_calls_their_own_techniques_and_blocks_sound_once() {
        let mut fight = Fight::new(3);
        fight.go_to(Phase::Fighting);
        for (art, _) in Art::TECHNIQUES {
            let calls = [0, 1].map(|side| {
                fight.act = None;
                let before = Frame::capture(&fight);
                fight.begin(art, side, false);
                let mut clips = Vec::new();
                before.play(&fight, Theme::Gladiators, false, |sample| clips.push(sample.pcm));
                assert_eq!(clips.len(), 1);
                clips[0]
            });
            assert!(calls[0] != calls[1]);
        }
        fight.begin(Art::Cut, 0, true);
        let before = Frame::capture(&fight);
        fight.act.as_mut().unwrap().t = 0.32;
        fight.play();
        let mut hit = Vec::new();
        before.play(&fight, Theme::Gladiators, false, |sample| hit.push(sample.pcm));
        assert!(hit == [clip!("block")]);
        Frame::capture(&fight).play(&fight, Theme::Gladiators, false, |_| panic!("repeated a frozen hit"));
    }
}
