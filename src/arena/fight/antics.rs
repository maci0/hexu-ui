//! Pre-round click effects and nine secrets. As in the duel, this handles no drawing and uses the same `x`
//! and `lift`.

use super::audio::{Cue, Takes};
use super::{Burst, Feast, Fight, Mote, MoteKind, Number, NumberKind, PIT_DEPTH, Phase, Pose, SKY, Thumb, Word};
use super::{home, ramp, side_of};
use crate::arena::Theme;
use crate::sound::effects::Sample;

const MOST_DUCKS: usize = 6;
/// Offscreen X boundary for beasts and runners.
const OFFSTAGE: f32 = 380.0;
/// When something that falls into the pit gets there.
const LANDS: f32 = 0.55;
const EATEN: f32 = 1.7;
const TOSS: f32 = 0.7;
const KNOCK: f32 = 0.9;
const SPIN: f32 = 0.9;
const WAVE: f32 = 2.4;
pub const WISH: f32 = 0.8;
/// The lights go out and come back on.
const DARK: (f32, f32) = (0.25, 3.0);
/// Both fighters poked within this time notice each other.
const TOGETHER: f32 = 1.6;
/// Judge approval close-up duration.
const APPROVAL: f32 = 3.8;
/// How far from the middle a dancer stands.
const DANCE: f32 = 36.0;

/// What there is to click on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Prop {
    Fighter(usize),
    Beast(usize),
    Judge,
    Versus,
    /// The disc on the banner of a side.
    Disc(usize),
    Crowd,
    Lamp,
    Sky,
    Floor,
    /// A duck by its number.
    Duck(u32),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Secret {
    Star,
    Pair,
    Pet,
    Escape,
    Shades,
    Letters,
    Tokens,
    Dark,
    Duck,
}

impl Secret {
    pub const ALL: [(Self, &str); 9] = [
        (Self::Star, "Starred on GitHub"),
        (Self::Pair, "Pair Programming"),
        (Self::Pet, "Who's a Good Boy?"),
        (Self::Escape, "Escaped the Sandbox"),
        (Self::Shades, "Looks Good to Me"),
        (Self::Letters, "Breaking Change"),
        (Self::Tokens, "Token Farmer"),
        (Self::Dark, "Dark Mode"),
        (Self::Duck, "Rubber Duck Debugging"),
    ];
}

/// What one fighter does on its own.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Stunt {
    Hop,
    Moonwalk,
    Dizzy,
    /// Off to the stars, and back under a parachute.
    Launch,
    /// Hit by a tomato.
    Splat,
}

impl Stunt {
    fn length(self) -> f32 {
        match self {
            Self::Hop => 0.7,
            Self::Moonwalk => 2.8,
            Self::Dizzy => 1.9,
            Self::Launch => 5.0,
            Self::Splat => 1.6,
        }
    }
}

/// What needs both fighters. One at a time.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Scene {
    Duet,
    /// This beast gets out of the pit.
    Escape(usize),
    Dark,
    Party,
}

impl Scene {
    fn length(self) -> f32 {
        match self {
            Self::Duet => 5.6,
            Self::Escape(_) => 5.2,
            Self::Dark => 5.6,
            Self::Party => 12.0,
        }
    }
}

/// What keeps the beasts busy.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Meal {
    Pet(usize),
    Treat,
    Letters,
}

impl Meal {
    fn length(self) -> f32 {
        match self {
            Self::Pet(_) => 2.2,
            Self::Treat => 2.8,
            Self::Letters => 3.1,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Speaker {
    Fighter(usize),
    Beast(usize),
    Judge,
    Duck(u32),
}

pub struct Bubble {
    pub from: Speaker,
    pub text: &'static str,
    age: f32,
}

pub struct Duck {
    pub number: u32,
    pub x: f32,
    /// Where it stands: above 0 behind the fighters, below in front of them.
    pub lift: f32,
    /// How far it is above that place.
    pub high: f32,
    speed: f32,
    pub left: bool,
}

/// Where the large letters in the middle are.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Letters {
    /// In their place, this much flatter and wider.
    Here(f32),
    /// On the way into the pit, 0 to 1.
    Falling(f32),
    /// Inside a beast.
    Eaten,
    /// On the way back out of the pit, 0 to 1.
    Back(f32),
    /// Pulled up to make room, 0 to 1.
    Raised(f32),
}

/// A beast on the floor of the arena.
pub struct Runaway {
    pub x: f32,
    pub lift: f32,
    pub left: bool,
    /// Jumps out of the pit or back into it.
    pub leaps: bool,
}

#[derive(Default)]
pub struct Antics {
    found: Vec<Secret>,
    cues: Vec<(Cue, f32)>,
    takes: Takes,
    pokes: [usize; 2],
    quiet: f32,
    exchange: usize,
    reply: Option<(usize, &'static str)>,
    /// When each fighter was last poked.
    poked: [Option<f32>; 2],
    pats: usize,
    rulings: usize,
    knocks: usize,
    tokens: usize,
    advice: usize,
    hatched: u32,
    stunts: [Option<(Stunt, f32)>; 2],
    scene: Option<(Scene, f32)>,
    meal: Option<(Meal, f32)>,
    /// Judge thumb pose and sunglasses state.
    ruling: Option<((Thumb, bool), f32)>,
    knock: Option<((), f32)>,
    spins: [Option<((), f32)>; 2],
    /// Crowd wave by origin position.
    wave: Option<(f32, f32)>,
    /// In-flight tomato origin and target.
    toss: Option<((f32, f32, usize), f32)>,
    wish: Option<((f32, f32), f32)>,
    /// All secrets are found, and the party waits for the stage to clear.
    party: bool,
    pub ducks: Vec<Duck>,
    pub bubbles: Vec<Bubble>,
}

const BANTER: [(&str, &str); 10] = [
    ("I know your next move.", "Then why are you there?"),
    ("I ran all the tests.", "You skipped the hard one."),
    ("My sword has a name.", "Is it Blunt?"),
    ("I fight in constant time.", "You lose in it, too."),
    ("I trained for this.", "On the wrong data."),
    ("You brought a duck?", "It found your bug."),
    ("The crowd loves me.", "That's your echo."),
    ("I can do this blindfolded.", "That explains the aim."),
    ("I've got a backup plan.", "Good. Start there."),
    ("I'll finish in one move.", "Resigning counts."),
];

/// What they say in each setting: a fighter when it is poked for the first, second and third time,
/// and a beast that is petted.
fn lines(theme: Theme) -> ([[&'static str; 3]; 2], &'static str) {
    match theme {
        Theme::Gladiators => (
            [
                ["Hey! Fresh polish!", "Behold: the moonwalk.", "Et tu, cursor?"],
                ["Mind the horns!", "Nobody saw this.", "Why are there two suns?"],
            ],
            "Purrrrr.",
        ),
        Theme::Atlantis => (
            [
                ["Easy on the fins!", "Catch the current!", "Which way is up?"],
                ["Watch the ink!", "Eight arms, two beats!", "Too much pressure."],
            ],
            "Bloop bloop!",
        ),
        Theme::Pirates => (
            [
                ["Avast! Hands off!", "Shake a leg!", "Why is the rum gone?"],
                ["Arr! That tickles!", "Sea legs, see?", "The ship is spinning."],
            ],
            "Doo doo doo doo!",
        ),
        Theme::Samurai => (
            [
                ["So dishonorable.", "An ancient technique.", "I see nine moons."],
                ["My hair took hours!", "Grandmother's dance.", "The floor attacked me."],
            ],
            "*happy dragon noises*",
        ),
        Theme::Space => (
            [
                ["Error 418: teapot.", "Low gravity mode.", "Reboot in 3... 2..."],
                ["Warranty void!", "Dance servos online.", "Blue screen, red suit."],
            ],
            "Phone home?",
        ),
        Theme::Western => (
            [
                ["Easy, partner.", "Boot scoot boogie.", "Too much sarsaparilla."],
                ["It's a vintage poncho!", "A line dance for one.", "This town is spinning."],
            ],
            "In a while...",
        ),
    }
}

/// Moves a clock on and stops it at the end of `length`.
fn tick<T: Copy>(clock: &mut Option<(T, f32)>, dt: f32, length: impl Fn(T) -> f32) -> Option<(T, f32)> {
    *clock = clock.map(|(what, t)| (what, t + dt)).filter(|&(what, t)| t < length(what));
    *clock
}

/// Up and down again while `way` goes from 0 to 1.
fn arc(way: f32) -> f32 {
    4.0 * way * (1.0 - way)
}

impl Antics {
    fn is_away(&self, side: usize) -> bool {
        matches!(self.stunts[side], Some((Stunt::Launch, _)))
    }

    /// Both fighters stand on the floor and nothing needs them.
    fn is_free(&self) -> bool {
        self.scene.is_none() && !self.is_away(0) && !self.is_away(1)
    }

    fn during(&self, scene: Scene) -> Option<f32> {
        self.scene.filter(|(now, _)| *now == scene).map(|(_, t)| t)
    }

    fn runs(&self) -> Option<(usize, f32)> {
        match self.scene {
            Some((Scene::Escape(beast), t)) => Some((beast, t)),
            _ => None,
        }
    }
}

/// What the picture asks for.
impl Fight {
    pub fn antics(&self) -> &Antics {
        &self.antics
    }

    /// Seconds into the party for all secrets.
    pub fn party(&self) -> Option<f32> {
        self.antics.during(Scene::Party)
    }

    /// Lights-out darkness (`0..=1`).
    pub fn darkness(&self) -> f32 {
        self.antics.during(Scene::Dark).map_or(0.0, |t| ramp(t, 0.0, DARK.0) - ramp(t, DARK.1, DARK.1 + 0.12))
    }

    pub fn letters(&self) -> Letters {
        let antics = &self.antics;
        let raised = |up: (f32, f32), down: (f32, f32), t: f32| {
            let way = ramp(t, up.0, up.1) - ramp(t, down.0, down.1);
            (way > 0.0).then_some(Letters::Raised(way))
        };
        let moved = match (antics.meal, antics.scene) {
            (Some((Meal::Letters, t)), _) => match t {
                t if t < LANDS => Some(Letters::Falling(t / LANDS)),
                t if t < 2.4 => Some(Letters::Eaten),
                t => Some(Letters::Back(ramp(t, 2.4, 3.0))),
            },
            (_, Some((Scene::Duet, t))) => raised((0.0, 0.25), (5.2, 5.45), t),
            // They leave while nobody can see it.
            (_, Some((Scene::Dark, t))) => raised((1.0, 1.1), (5.2, 5.45), t),
            (_, Some((Scene::Party, t))) => raised((0.0, 0.25), (11.6, 11.85), t),
            _ => None,
        };
        let wobble = antics.knock.map_or(0.0, |(_, t)| 0.38 * (-4.5 * t).exp() * (t * 24.0).cos());
        moved.unwrap_or(Letters::Here(wobble))
    }

    /// Something to eat on its way into the pit, 0 to 1.
    pub fn treat(&self) -> Option<f32> {
        match self.antics.meal {
            Some((Meal::Treat, t)) if t < LANDS => Some(t / LANDS),
            _ => None,
        }
    }

    pub fn runaway(&self) -> Option<Runaway> {
        let (beast, t) = self.antics.runs()?;
        let out = side_of(beast);
        let leap = |way: f32, from: (f32, f32), to: (f32, f32)| Runaway {
            x: out * (from.0 + (to.0 - from.0) * way),
            lift: from.1 + (to.1 - from.1) * way + 46.0 * arc(way),
            left: out < 0.0,
            leaps: true,
        };
        let runs = |x: f32| Runaway { x: out * x, lift: 0.0, left: out < 0.0, leaps: false };
        Some(match t {
            t if t < 0.6 => leap(t / 0.6, (12.0, -PIT_DEPTH), (62.0, 0.0)),
            t if t < 2.12 => runs((62.0 + 300.0 * (t - 0.6)).min(OFFSTAGE)),
            t if t < 3.22 => runs(-OFFSTAGE + 300.0 * (t - 2.12)),
            t if t < 3.75 => leap((t - 3.22) / 0.53, (-50.0, 0.0), (12.0, -PIT_DEPTH)),
            _ => return None,
        })
    }

    /// This beast is not in the pit.
    pub fn is_out(&self, beast: usize) -> bool {
        self.runaway().is_some() && self.antics.runs().is_some_and(|(out, _)| out == beast)
    }

    /// The fighter hangs on a parachute.
    pub fn floats(&self, side: usize) -> bool {
        matches!(self.antics.stunts[side], Some((Stunt::Launch, t)) if (2.2..4.6).contains(&t))
    }

    /// A tomato in the air.
    pub fn tomato(&self) -> Option<(f32, f32)> {
        let ((x, lift, side), t) = self.antics.toss?;
        let way = t / TOSS;
        Some((x + (home(side) - x) * way, lift + (50.0 - lift) * way + 26.0 * arc(way)))
    }

    /// Falling star click position and age.
    pub fn wish(&self) -> Option<((f32, f32), f32)> {
        self.antics.wish
    }

    /// The sunglasses of the judge have come down this far, 0 to 1.
    pub fn shades(&self) -> Option<f32> {
        match (self.antics.ruling, self.party()) {
            (_, Some(t)) => Some(ramp(t, 0.2, 1.0)),
            (Some(((_, true), t)), _) => Some(ramp(t, 0.1, 1.0)),
            _ => None,
        }
    }

    /// The judge approves close up: seconds since it came into the picture and until it leaves.
    pub fn approval(&self) -> Option<(f32, f32)> {
        self.antics.ruling.filter(|((_, shades), t)| *shades && *t < APPROVAL).map(|(_, t)| (t, APPROVAL - t))
    }

    /// How wide a disc on a banner looks while it spins, 0 to 1.
    pub fn disc_width(&self, side: usize) -> f32 {
        self.antics.spins[side].map_or(1.0, |(_, t)| (t / SPIN * std::f32::consts::TAU * 1.5).cos().abs())
    }

    /// Crowd wave jump height at `x` (`0..=1`).
    pub fn surge(&self, x: f32) -> f32 {
        self.antics.wave.map_or(0.0, |(from, t)| (1.0 - ((x - from).abs() - t * 300.0).abs() / 34.0).max(0.0))
    }

    pub(super) fn snack(&self) -> Option<Feast> {
        let (meal, t) = self.antics.meal?;
        Some(match (meal, t) {
            (Meal::Pet(beast), _) => Feast::Petted(beast),
            (_, t) if t < 0.2 => Feast::Watching,
            (_, t) if t < LANDS => Feast::Pouncing((t - 0.2) / (LANDS - 0.2)),
            (_, t) if t < EATEN => Feast::Eating,
            _ => Feast::Fed,
        })
    }

    /// Judge thumb pose between rounds.
    pub(super) fn whim(&self) -> Thumb {
        if self.party().is_some() { Thumb::Up } else { self.antics.ruling.map_or(Thumb::Calm, |((thumb, _), _)| thumb) }
    }

    /// Someone who left for the stars twinkles: where, and how far that has come from 0 to 1.
    pub(super) fn launched(&self) -> Option<(f32, f32)> {
        (0..2).find_map(|side| match self.antics.stunts[side] {
            Some((Stunt::Launch, t)) if (0.75..1.7).contains(&t) => Some((home(side) * 1.15, (t - 0.75) / 0.95)),
            _ => None,
        })
    }
}

/// What a click does.
impl Fight {
    fn cue(&mut self, sound: Cue, x: f32) {
        self.antics.cues.push((sound, x));
    }

    /// Drain after clicks and animation, even on muted frames.
    pub fn lobby_sounds(&mut self, theme: Theme) -> impl Iterator<Item = Sample> {
        let takes = &mut self.antics.takes;
        self.antics.cues.drain(..).map(move |(cue, x)| takes.sample(cue, theme, x))
    }

    /// Someone clicked on `prop` at `x`, `lift`. Once a round has begun nobody has time for jokes.
    pub fn click(&mut self, prop: Prop, x: f32, lift: f32, theme: Theme) -> Option<()> {
        if self.phase != Phase::Lobby || self.approval().is_some() {
            return None;
        }
        match prop {
            Prop::Fighter(side) => self.poke(side, theme)?,
            Prop::Beast(beast) => self.pat(beast, theme)?,
            Prop::Judge => self.appeal(),
            Prop::Versus => self.knock()?,
            Prop::Disc(side) => self.farm(side, x, lift),
            Prop::Crowd => self.cheer(x, lift),
            Prop::Lamp => {
                if self.antics.is_free() && self.antics.meal.is_none() {
                    self.start(Scene::Dark);
                    self.cue(Cue::Switch, x);
                } else {
                    return None;
                }
            }
            Prop::Sky => {
                self.antics.wish = Some(((x, lift), 0.0));
                self.cue(Cue::Star, x);
            }
            Prop::Floor => self.hatch(x, lift),
            Prop::Duck(number) => self.ask(number)?,
        }
        self.antics.quiet = 0.0;
        if !matches!(prop, Prop::Fighter(_)) {
            self.antics.reply = None;
        }
        Some(())
    }

    fn start(&mut self, scene: Scene) {
        self.antics.reply = None;
        self.antics.scene = Some((scene, 0.0));
        self.antics.stunts = [None; 2];
    }

    fn say(&mut self, from: Speaker, text: &'static str) {
        self.antics.bubbles.retain(|bubble| bubble.from != from);
        self.antics.bubbles.push(Bubble { from, text, age: 0.0 });
    }

    fn find(&mut self, secret: Secret) {
        if self.antics.found.contains(&secret) {
            return;
        }
        self.antics.found.push(secret);
        self.cue(Cue::Secret(secret), 0.0);
        let (found, all) = (self.antics.found.len(), Secret::ALL.len());
        let title = Secret::ALL.iter().find(|(known, _)| *known == secret).map_or("", |(_, title)| title);
        self.technique = Some((format!("Secret {found} of {all}: {title}"), 3.2));
        self.antics.party = found == all;
    }

    fn poke(&mut self, side: usize, theme: Theme) -> Option<()> {
        if self.antics.scene.is_some() || self.antics.is_away(side) {
            return None;
        }
        let other = self.antics.poked[1 - side];
        self.antics.poked[side] = Some(self.time);
        if other.is_some_and(|then| self.time - then < TOGETHER) && !self.antics.is_away(1 - side) {
            self.antics.poked = [None; 2];
            self.antics.bubbles.clear();
            self.start(Scene::Duet);
            self.cue(Cue::Dash, 0.0);
            return Some(());
        }
        let pokes = [
            (Stunt::Hop, Cue::Startled(side), Some("Was that your big move?")),
            (Stunt::Moonwalk, Cue::Laugh(side), Some("Keep backing up.")),
            (Stunt::Dizzy, Cue::Dazed(side), Some("Try aiming at one of me.")),
            (Stunt::Launch, Cue::Yelp(side), None),
        ];
        let turn = self.antics.pokes[side] % pokes.len();
        self.antics.pokes[side] += 1;
        let (stunt, reaction, reply) = pokes[turn];
        self.antics.stunts[side] = Some((stunt, 0.0));
        self.cue(reaction, home(side));
        if stunt == Stunt::Hop {
            self.cue(Cue::Hop, home(side));
        }
        self.antics.reply = reply.map(|text| (1 - side, text));
        let says = lines(theme).0[side];
        self.say(Speaker::Fighter(side), says.get(turn).copied().unwrap_or("Uh-oh."));
        Some(())
    }

    fn pat(&mut self, beast: usize, theme: Theme) -> Option<()> {
        let busy = matches!(self.antics.meal, Some((Meal::Treat | Meal::Letters, _)));
        if busy || self.antics.runs().is_some() {
            return None;
        }
        let turn = if self.antics.is_free() { self.antics.pats % 3 } else { 0 };
        self.antics.pats += usize::from(self.antics.is_free());
        self.antics.meal = None;
        match turn {
            0 => {
                self.antics.meal = Some((Meal::Pet(beast), 0.0));
                self.say(Speaker::Beast(beast), lines(theme).1);
                self.cue(Cue::Pet, side_of(beast) * 20.0);
            }
            1 => {
                self.antics.meal = Some((Meal::Treat, 0.0));
                self.cue(Cue::Toss, 0.0);
            }
            _ => {
                self.start(Scene::Escape(beast));
                self.cue(Cue::Escape, 0.0);
            }
        }
        Some(())
    }

    fn appeal(&mut self) {
        let (thumb, says) = [
            (Thumb::Sideways, Some("It depends.")),
            // Close up, where words have their own place.
            (Thumb::Up, None),
            (Thumb::Down, Some("Needs more tests.")),
        ][self.antics.rulings % 3];
        self.antics.rulings += 1;
        self.antics.ruling = Some(((thumb, thumb == Thumb::Up), 0.0));
        self.cue(Cue::Judge(thumb), 0.0);
        match says {
            Some(says) => self.say(Speaker::Judge, says),
            None => self.antics.bubbles.clear(),
        }
    }

    fn knock(&mut self) -> Option<()> {
        if !matches!(self.letters(), Letters::Here(_)) {
            return None;
        }
        self.antics.knocks += 1;
        let ready = self.antics.meal.is_none() && self.antics.runs().is_none();
        if self.antics.knocks >= 3 && ready {
            self.antics.knocks = 0;
            self.antics.meal = Some((Meal::Letters, 0.0));
            self.cue(Cue::Fall, 0.0);
        } else {
            self.antics.knock = Some(((), 0.0));
            self.cue(Cue::Spring, 0.0);
            let aside = [-88.0, 88.0][self.antics.knocks % 2];
            self.shout(Word::Latin("BOING!"), aside, 78.0, 0.6);
        }
        Some(())
    }

    fn farm(&mut self, side: usize, x: f32, lift: f32) {
        self.antics.spins[side] = Some(((), 0.0));
        self.antics.tokens += 1;
        if self.antics.tokens < 3 {
            self.cue(Cue::Coin(side), x);
            self.coin(x, lift, 0.0);
            self.numbers.push(Number { text: "+1 token".into(), x, lift, age: 0.0, kind: NumberKind::Heavy });
            return;
        }
        self.antics.tokens = 0;
        self.cue(Cue::Jackpot, 0.0);
        self.antics.spins = [Some(((), 0.0)); 2];
        self.shout(Word::Latin("1M CONTEXT!"), 0.0, 96.0, 1.6);
        for i in 0..44 {
            let aside = (self.chance() - 0.5) * 150.0;
            self.coin(if i % 2 == 0 { x } else { -x }, lift, aside);
        }
        self.find(Secret::Tokens);
    }

    fn coin(&mut self, x: f32, lift: f32, vx: f32) {
        let seed = self.chance();
        self.motes.push(Mote { x, lift, vx, vy: 110.0 + 90.0 * seed, age: 0.0, life: 2.2, kind: MoteKind::Coin, seed });
    }

    fn cheer(&mut self, x: f32, lift: f32) {
        if self.antics.wave.is_none() {
            self.cue(Cue::Wave, x);
        } else {
            self.cue(Cue::Clap, x);
        }
        self.antics.wave = Some((x, 0.0));
        for _ in 0..16 {
            let (aside, seed) = (self.chance() - 0.5, self.chance());
            let (vx, vy) = (aside * 60.0, -8.0 - 26.0 * seed);
            self.motes.push(Mote { x: x + aside * 60.0, lift: lift + 12.0 * seed, vx, vy, age: 0.0, life: 2.4, kind: MoteKind::Petal, seed });
        }
        let side = usize::from(x > 0.0);
        if self.antics.toss.is_none() && self.antics.is_free() {
            self.antics.toss = Some(((x, lift, side), 0.0));
            self.cue(Cue::Toss, x);
        }
    }

    fn hatch(&mut self, x: f32, lift: f32) {
        self.cue(Cue::Hatch, x);
        self.antics.hatched += 1;
        let number = self.antics.hatched;
        if self.antics.ducks.len() >= MOST_DUCKS {
            let old = self.antics.ducks.remove(0);
            self.cue(Cue::Poof, old.x);
            self.burst(Burst::Dust, old.x, old.lift.max(-20.0), old.left, 1.0);
        }
        self.antics.ducks.push(Duck { number, x, lift, high: 190.0, speed: 0.0, left: x > 0.0 });
    }

    fn ask(&mut self, number: u32) -> Option<()> {
        const ADVICE: [&str; 7] = [
            "Quack. Explain it to me.",
            "What did the error say?",
            "It's always DNS.",
            "Works on my pond.",
            "Did you save the file?",
            "Maybe it's a cache.",
            "Delete it. Trust me.",
        ];
        let duck = self.antics.ducks.iter_mut().find(|duck| duck.number == number)?;
        duck.speed = 150.0;
        duck.left = !duck.left;
        let x = duck.x;
        self.cue(Cue::Quack, x);
        let advice = ADVICE[self.antics.advice % ADVICE.len()];
        self.antics.advice += 1;
        self.say(Speaker::Duck(number), advice);
        self.find(Secret::Duck);
        Some(())
    }
}

/// What comes of it.
impl Fight {
    fn quip(&mut self, side: usize, text: &'static str) {
        self.say(Speaker::Fighter(side), text);
        self.cue(Cue::Banter(side), self.fighters[side].x);
    }

    fn banter(&mut self, dt: f32) {
        let antics = &mut self.antics;
        if !antics.is_free() || antics.meal.is_some() || antics.toss.is_some() || antics.ruling.is_some() {
            antics.reply = None;
            return;
        }
        if !antics.bubbles.is_empty() {
            return;
        }
        if let Some((side, text)) = antics.reply.take() {
            self.quip(side, text);
            return;
        }
        antics.quiet += dt;
        let pause = if antics.exchange == 0 { 5.0 } else { 14.0 };
        if antics.quiet >= pause {
            let side = antics.exchange % 2;
            let (line, reply) = BANTER[antics.exchange % BANTER.len()];
            antics.exchange += 1;
            antics.quiet = 0.0;
            antics.reply = Some((1 - side, reply));
            self.quip(side, line);
        }
    }

    /// Moves the jokes on, after both fighters have taken their usual places.
    pub(super) fn clown(&mut self, dt: f32) {
        let antics = &mut self.antics;
        for bubble in &mut antics.bubbles {
            bubble.age += dt;
        }
        antics.bubbles.retain(|bubble| bubble.age < 2.2);
        self.banter(dt);
        let antics = &mut self.antics;
        tick(&mut antics.knock, dt, |()| KNOCK);
        tick(&mut antics.wave, dt, |_| WAVE);
        tick(&mut antics.wish, dt, |_| WISH);
        for spin in &mut antics.spins {
            tick(spin, dt, |()| SPIN);
        }
        if let Some(((_, true), t)) = tick(&mut antics.ruling, dt, |(_, shades)| if shades { 6.5 } else { 2.2 })
        {
            if t >= 1.0 && t - dt < 1.0 {
                self.cue(Cue::Shades, 0.0);
            }
            if t >= 1.9 {
                self.find(Secret::Shades);
            }
        }
        self.bounce(dt);
        self.fly(dt);
        for side in 0..2 {
            self.perform(side, dt);
        }
        self.feed(dt);
        if self.antics.party && self.technique.is_none() && self.antics.is_free() && self.antics.meal.is_none() {
            self.antics.party = false;
            // Whoever wants to may look for them again.
            self.antics.found.clear();
            self.start(Scene::Party);
            self.cue(Cue::Party, 0.0);
        }
        match tick(&mut self.antics.scene, dt, Scene::length) {
            Some((Scene::Duet, t)) => self.duet(t, dt),
            Some((Scene::Escape(beast), t)) => self.escape(beast, t, dt),
            Some((Scene::Dark, t)) => self.black_out(t, dt),
            Some((Scene::Party, t)) => self.celebrate(t, dt),
            None => {}
        }
    }

    fn bounce(&mut self, dt: f32) {
        let mut squeaks = Vec::new();
        for duck in &mut self.antics.ducks {
            if duck.high <= 0.0 && duck.speed <= 0.0 {
                continue;
            }
            duck.speed -= 720.0 * dt;
            duck.high += duck.speed * dt;
            if duck.high <= 0.0 {
                duck.high = 0.0;
                // A hard landing squeaks.
                if duck.speed < -300.0 {
                    squeaks.push((duck.number, duck.x));
                }
                duck.speed = if duck.speed < -60.0 { duck.speed * -0.32 } else { 0.0 };
            }
        }
        for (number, x) in squeaks {
            self.cue(Cue::Squeak, x);
            self.say(Speaker::Duck(number), "Squeak!");
        }
    }

    fn fly(&mut self, dt: f32) {
        let Some(((_, _, side), _)) = self.antics.toss else { return };
        if tick(&mut self.antics.toss, dt, |_| TOSS).is_some() {
            return;
        }
        for _ in 0..16 {
            let (aside, seed) = (self.chance() - 0.5, self.chance());
            let (vx, vy) = (aside * 150.0, 90.0 * seed);
            self.motes.push(Mote { x: home(side), lift: 50.0, vx, vy, age: 0.0, life: 0.8, kind: MoteKind::Juice, seed });
        }
        self.cue(Cue::Splat, home(side));
        self.shout(Word::Latin("SPLAT!"), home(side) + side_of(side) * 66.0, 34.0, 0.7);
        if self.antics.is_free() {
            self.antics.stunts[side] = Some((Stunt::Splat, 0.0));
            self.say(Speaker::Fighter(side), "Everyone's a reviewer.");
        }
    }

    fn perform(&mut self, side: usize, dt: f32) {
        let Some((stunt, t)) = tick(&mut self.antics.stunts[side], dt, Stunt::length) else { return };
        let now = |when: f32| t >= when && t - dt < when;
        let out = side_of(side);
        let fighter = &mut self.fighters[side];
        match stunt {
            Stunt::Hop => {
                fighter.pose = if t < 0.42 { Pose::Leap } else { Pose::Land };
                fighter.lift = 30.0 * arc(ramp(t, 0.0, 0.42));
                if now(0.42) {
                    self.cue(Cue::Land, home(side));
                }
            }
            Stunt::Moonwalk => {
                // Backwards both ways, with a spin in between.
                fighter.x = home(side) + out * 54.0 * (ramp(t, 0.2, 1.3) - ramp(t, 1.6, 2.7));
                let spins = (1.3..1.6).contains(&t);
                fighter.pose = if spins { Pose::Win } else { Pose::Walk };
                fighter.left = if spins { (t * 20.0) as usize % 2 == 0 } else { (side == 1) != (t >= 1.6) };
                let x = fighter.x;
                self.tune(x, 60.0, 0.07);
                if now(0.2) || now(1.6) {
                    self.cue(Cue::Shuffle, x);
                }
                if now(1.3) {
                    self.cue(Cue::Spin, x);
                }
            }
            Stunt::Dizzy => {
                fighter.pose = Pose::Dazed;
                fighter.x = home(side) + (t * 4.0).sin() * 9.0;
                if now(0.55) {
                    self.cue(Cue::Dizzy, home(side));
                }
            }
            Stunt::Splat => {
                fighter.pose = if t < 0.5 { Pose::HitFace } else { Pose::Dazed };
                if now(0.5) {
                    self.cue(Cue::Sputter(side), home(side));
                }
            }
            Stunt::Launch => {
                fighter.x = home(side);
                (fighter.pose, fighter.lift) = match t {
                    t if t < 0.35 => (Pose::Land, 0.0),
                    t if t < 0.75 => (Pose::Thrown, SKY * ramp(t, 0.35, 0.75)),
                    t if t < 2.2 => (Pose::Gone, SKY),
                    t if t < 4.6 => {
                        fighter.x += ((t - 4.6) * 2.6).sin() * 16.0;
                        (Pose::Raise, SKY * (1.0 - ramp(t, 2.2, 4.6)))
                    }
                    _ => (Pose::Land, 0.0),
                };
                if now(0.35) {
                    self.cue(Cue::Launch, home(side));
                    self.shout(Word::Latin("YEET!"), home(side) * 0.55, 88.0, 0.7);
                    self.crater(home(side));
                    self.shake = 5.0;
                }
                if now(0.35) || now(4.6) {
                    self.burst(Burst::Dust, home(side), 0.0, side == 1, 1.0);
                }
                if now(1.1) {
                    self.cue(Cue::Star, home(side));
                    self.find(Secret::Star);
                }
                if now(2.2) {
                    self.cue(Cue::Chute, home(side));
                }
                if now(3.3) {
                    self.quip(side, "I can see my repo from here!");
                }
                if now(4.6) {
                    self.cue(Cue::Land, home(side));
                }
            }
        }
    }

    fn feed(&mut self, dt: f32) {
        let Some((meal, t)) = tick(&mut self.antics.meal, dt, Meal::length) else { return };
        let now = |when: f32| t >= when && t - dt < when;
        if let Meal::Pet(beast) = meal {
            if self.chance() < 0.1 {
                let x = side_of(beast) * 20.0 + (self.chance() - 0.5) * 44.0;
                self.float(MoteKind::Heart, x, 26.0 - PIT_DEPTH);
            }
            if now(0.6) {
                self.find(Secret::Pet);
            }
            return;
        }
        if now(LANDS) {
            self.cue(if meal == Meal::Treat { Cue::Chomp } else { Cue::Crunch }, 0.0);
            self.burst(Burst::Dust, 0.0, -PIT_DEPTH, false, 1.4);
            self.shake = 4.0;
            self.shout(Word::Latin(if meal == Meal::Treat { "NOM!" } else { "CRUNCH!" }), 92.0, -34.0, 0.8);
        }
        if (LANDS..EATEN).contains(&t) {
            self.shake = self.shake.max(0.8);
        }
        if now(EATEN + 0.2) {
            self.cue(Cue::Burp, 0.0);
            if meal == Meal::Treat {
                self.say(Speaker::Beast(1), "Burp. Pardon me.");
            } else {
                self.shout(Word::Latin("BUUURP!"), -92.0, -30.0, 0.9);
            }
        }
        if meal == Meal::Letters && now(2.4) {
            self.burst(Burst::Dust, 0.0, -PIT_DEPTH, true, 1.4);
            self.find(Secret::Letters);
        }
        if meal == Meal::Letters && now(3.0) {
            self.antics.knock = Some(((), 0.0));
            self.cue(Cue::Spring, 0.0);
        }
    }

    /// A heart or a note that rises.
    fn float(&mut self, kind: MoteKind, x: f32, lift: f32) {
        let seed = self.chance();
        self.motes.push(Mote { x, lift, vx: 0.0, vy: 22.0 + 16.0 * seed, age: 0.0, life: 1.5, kind, seed });
    }

    fn tune(&mut self, x: f32, lift: f32, rate: f32) {
        if self.chance() < rate {
            let aside = (self.chance() - 0.5) * 50.0;
            self.float(MoteKind::Note, x + aside, lift);
        }
    }

    /// Both step to the same beat, mirrored.
    fn dance(&mut self, t: f32, dt: f32) {
        const BEAT: f32 = 0.42;
        /// The pose, a step outwards and a hop.
        const STEPS: [(Pose, f32, f32); 8] = [
            (Pose::Guard, 12.0, 0.0),
            (Pose::Raise, 0.0, 6.0),
            (Pose::Guard, 12.0, 0.0),
            (Pose::Raise, 0.0, 6.0),
            (Pose::Kick, 6.0, 12.0),
            (Pose::Win, 16.0, 0.0),
            (Pose::Land, 16.0, 0.0),
            (Pose::Win, 0.0, 22.0),
        ];
        let count = (t / BEAT) as usize;
        if t - dt < count as f32 * BEAT {
            self.cue(if count.is_multiple_of(2) { Cue::Step } else { Cue::Clap }, 0.0);
        }
        let way = (t / BEAT).fract();
        let (pose, step, hop) = STEPS[count % STEPS.len()];
        let (_, before, _) = STEPS[(count + STEPS.len() - 1) % STEPS.len()];
        let spins = count % STEPS.len() == 5 && (way * 6.0) as usize % 2 == 1;
        for (side, fighter) in self.fighters.iter_mut().enumerate() {
            fighter.pose = pose;
            fighter.x = side_of(side) * (DANCE + before + (step - before) * (way * 3.0).min(1.0));
            fighter.lift = hop * arc(way);
            fighter.left = (side == 1) != spins;
        }
        self.tune(0.0, 70.0, 0.09);
    }

    /// Both cross the floor between home and `gap` from the middle, `way` 0 to 1.
    fn cross(&mut self, pose: Pose, gap: f32, way: f32, high: f32) {
        for (side, fighter) in self.fighters.iter_mut().enumerate() {
            fighter.pose = pose;
            fighter.x = home(side) + (side_of(side) * gap - home(side)) * way;
            fighter.lift = high * arc(way);
        }
    }

    fn duet(&mut self, t: f32, dt: f32) {
        let now = |when: f32| t >= when && t - dt < when;
        match t {
            t if t < 0.35 => self.cross(Pose::Dash, DANCE, ramp(t, 0.0, 0.35), 0.0),
            t if t < 0.75 => self.cross(Pose::Thrust, DANCE, 1.0, 0.0),
            t if t < 4.95 => self.dance(t - 0.75, dt),
            t if t < 5.35 => self.cross(Pose::Leap, DANCE, 1.0 - ramp(t, 4.95, 5.3), 34.0),
            _ => self.cross(Pose::Land, DANCE, 0.0, 0.0),
        }
        if now(0.4) {
            self.cue(Cue::HighFive, 0.0);
            self.sparks(0.0, 44.0, 22);
            self.shout(Word::Latin("HIGH FIVE!"), 0.0, 92.0, 0.8);
        }
        if now(1.6) {
            self.find(Secret::Pair);
        }
        if now(5.0) {
            self.quip(0, "Nailed it.");
        }
        if now(5.3) {
            self.cue(Cue::Land, 0.0);
        }
        if now(5.45) {
            self.antics.knock = Some(((), 0.0));
        }
    }

    /// A beast chases a fighter once around the arena, and the other one gets out of the way.
    fn escape(&mut self, beast: usize, t: f32, dt: f32) {
        let now = |when: f32| t >= when && t - dt < when;
        let out = side_of(beast);
        let runner = &mut self.fighters[beast];
        let legs = if (t * 9.0) as usize % 2 == 0 { Pose::Walk } else { Pose::Dash };
        if t < 3.24 {
            runner.left = if t < 0.5 { beast == 1 } else { out < 0.0 };
        }
        (runner.pose, runner.x) = match t {
            t if t < 0.2 => (Pose::Idle, home(beast)),
            t if t < 0.5 => (Pose::HitFace, home(beast)),
            t if t < 1.7 => (legs, out * (home(1) + 300.0 * (t - 0.5)).min(OFFSTAGE)),
            t if t < 3.24 => (legs, out * (-OFFSTAGE + 306.0 * (t - 1.7)).min(home(1))),
            _ => (Pose::Dazed, home(beast)),
        };
        let other = &mut self.fighters[1 - beast];
        for from in [2.42, 2.86] {
            if (from..from + 0.42).contains(&t) {
                other.pose = Pose::Leap;
                other.x = home(1 - beast);
                other.lift = 66.0 * arc((t - from) / 0.42);
            }
        }
        if now(0.25) {
            self.say(Speaker::Fighter(beast), "NOPE!");
            self.cue(Cue::Yelp(beast), home(beast));
        }
        if now(0.6) || now(2.12) {
            self.cue(Cue::Scurry, self.fighters[beast].x);
        }
        if now(2.42) || now(2.86) {
            self.cue(Cue::Hop, home(1 - beast));
        }
        if now(3.7) {
            self.cue(Cue::Plunge, 0.0);
        }
        if now(0.05) || now(3.7) {
            self.burst(Burst::Dust, 0.0, -PIT_DEPTH, false, 1.4);
            self.shake = 5.0;
        }
        // The floor suffers.
        if let Some(Runaway { x, leaps: false, left, .. }) = self.runaway()
            && self.chance() < 0.14
        {
            self.burst(Burst::Dust, x - out * 24.0, 0.0, left, 0.6);
        }
        if now(3.8) {
            self.quip(beast, "I meant to do that.");
            self.find(Secret::Escape);
        }
    }

    fn black_out(&mut self, t: f32, dt: f32) {
        const HUG: f32 = 15.0;
        let now = |when: f32| t >= when && t - dt < when;
        match t {
            t if t < DARK.0 => {}
            t if t < 4.8 => self.cross(Pose::HitBelly, HUG, ramp(t, 0.6, 2.6), 0.0),
            t if t < 5.2 => self.cross(Pose::Leap, HUG, 1.0 - ramp(t, 4.8, 5.15), 44.0),
            _ => self.cross(Pose::Land, HUG, 0.0, 0.0),
        }
        if now(0.4) {
            self.quip(0, "Who turned off the lights?");
        }
        if now(1.7) {
            self.antics.bubbles.clear();
            self.quip(1, "That was my foot!");
        }
        if now(2.3) {
            self.cue(Cue::Crash, 0.0);
            self.shout(Word::Latin("*crash*"), 0.0, 96.0, 0.6);
        }
        if now(DARK.1) {
            self.cue(Cue::Light, 0.0);
            self.antics.bubbles.clear();
        }
        if (DARK.1..4.7).contains(&t) && self.chance() < 0.08 {
            let x = (self.chance() - 0.5) * 50.0;
            self.float(MoteKind::Heart, x, 58.0);
        }
        if now(3.9) {
            self.quip(0, "We were... pairing.");
        }
        if now(4.8) {
            self.cue(Cue::Hop, 0.0);
            self.find(Secret::Dark);
        }
        if now(5.15) {
            self.cue(Cue::Land, 0.0);
        }
        if now(5.45) {
            self.antics.knock = Some(((), 0.0));
        }
    }

    fn celebrate(&mut self, t: f32, dt: f32) {
        match t {
            t if t < 0.35 => self.cross(Pose::Dash, DANCE, ramp(t, 0.0, 0.35), 0.0),
            t if t < 11.3 => self.dance(t - 0.35, dt),
            t if t < 11.7 => self.cross(Pose::Leap, DANCE, 1.0 - ramp(t, 11.3, 11.65), 34.0),
            _ => self.cross(Pose::Land, DANCE, 0.0, 0.0),
        }
        if t < 10.5 {
            self.petals();
        }
        if t - dt <= 0.0 {
            self.technique = Some((format!("All {} secrets found", Secret::ALL.len()), 4.0));
        }
        if t >= 11.65 && t - dt < 11.65 {
            self.cue(Cue::Land, 0.0);
        }
        if t >= 11.85 && t - dt < 11.85 {
            self.antics.knock = Some(((), 0.0));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Activity, Bout, Corner, Ruling};
    use super::*;

    const STEP: f32 = 1.0 / 60.0;
    const EVERY: [Prop; 11] = [
        Prop::Fighter(0),
        Prop::Fighter(1),
        Prop::Beast(0),
        Prop::Beast(1),
        Prop::Judge,
        Prop::Versus,
        Prop::Disc(0),
        Prop::Crowd,
        Prop::Lamp,
        Prop::Sky,
        Prop::Floor,
    ];

    fn run(fight: &mut Fight, seconds: f32, mut each: impl FnMut(&mut Fight)) {
        let mut idle = [Activity::default(), Activity::default()];
        let bout = Bout { corners: [Corner::Arriving; 2], ruling: Ruling::None };
        for _ in 0..(seconds / STEP) as usize {
            fight.advance(STEP, bout, idle.each_mut());
            each(fight);
        }
    }

    fn click(fight: &mut Fight, prop: Prop) {
        let _ = fight.click(prop, 150.0, 60.0, Theme::Gladiators);
    }

    fn is_quiet(fight: &Fight) -> bool {
        let antics = &fight.antics;
        antics.scene.is_none() && antics.meal.is_none() && antics.stunts == [None; 2] && antics.toss.is_none()
    }

    #[test]
    fn every_secret_can_be_found_and_all_of_them_make_a_party() {
        let mut fight = Fight::lobby();
        let ways: [(Secret, &[Prop]); 9] = [
            (Secret::Pet, &[Prop::Beast(0)]),
            (Secret::Escape, &[Prop::Beast(0), Prop::Beast(1)]),
            (Secret::Shades, &[Prop::Judge, Prop::Judge]),
            (Secret::Letters, &[Prop::Versus; 3]),
            (Secret::Tokens, &[Prop::Disc(0), Prop::Disc(1), Prop::Disc(0)]),
            (Secret::Dark, &[Prop::Lamp]),
            (Secret::Duck, &[Prop::Floor, Prop::Duck(1)]),
            (Secret::Star, &[Prop::Fighter(0); 4]),
            (Secret::Pair, &[]),
        ];
        for (n, (secret, clicks)) in ways.into_iter().enumerate() {
            for prop in clicks {
                click(&mut fight, *prop);
                run(&mut fight, 6.0, |_| {});
            }
            if secret == Secret::Pair {
                click(&mut fight, Prop::Fighter(0));
                run(&mut fight, 0.3, |_| {});
                click(&mut fight, Prop::Fighter(1));
                run(&mut fight, 2.0, |_| {});
            }
            assert_eq!(fight.antics.found.last(), Some(&secret));
            assert_eq!(fight.antics.found.len(), n + 1);
        }
        let mut danced = 0.0;
        run(&mut fight, 24.0, |fight| danced += STEP * f32::from(u8::from(fight.party().is_some())));
        assert!((11.5..12.5).contains(&danced), "one party: {danced}");
        assert!(is_quiet(&fight) && fight.antics.found.is_empty(), "the hunt starts over");
    }

    #[test]
    fn any_clicks_at_any_time_leave_the_stage_in_order() {
        let mut fight = Fight::lobby();
        let (mut tick, mut dice) = (0_u32, 9_u32);
        run(&mut fight, 400.0, |fight| {
            tick += 1;
            dice = dice.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            if tick % 5 == 0 {
                let ducks: Vec<Prop> = fight.antics.ducks.iter().map(|duck| Prop::Duck(duck.number)).collect();
                let all: Vec<Prop> = EVERY.into_iter().chain(ducks).collect();
                click(fight, all[(dice >> 16) as usize % all.len()]);
            }
            assert!(fight.fighters.iter().all(|fighter| fighter.x.abs() <= OFFSTAGE && (0.0..=SKY).contains(&fighter.lift)));
            assert!(fight.antics.ducks.len() <= MOST_DUCKS && fight.motes.len() < 700, "{}", fight.motes.len());
        });
        run(&mut fight, 30.0, |_| {});
        assert!(is_quiet(&fight));
        assert_eq!(fight.letters(), Letters::Here(0.0));
        for (side, fighter) in fight.fighters.iter().enumerate() {
            assert!((fighter.x - home(side)).abs() < 5.0 && fighter.lift == 0.0 && fighter.left == (side == 1));
        }
    }

    /// The light may change as often as a flash may: see the test of the duel.
    #[test]
    fn hammering_the_light_switch_does_not_make_it_flicker() {
        let mut fight = Fight::lobby();
        let (mut changes, mut was, mut clock) = (Vec::new(), false, 0.0);
        run(&mut fight, 60.0, |fight| {
            clock += STEP;
            click(fight, Prop::Lamp);
            let dark = fight.darkness() > 0.5;
            if dark != was {
                changes.push(clock);
            }
            was = dark;
        });
        assert!(changes.len() > 10);
        assert!(changes.windows(2).all(|pair| pair[1] - pair[0] > 0.5), "{changes:?}");
    }

    #[test]
    fn banter_takes_turns_and_clicks_interrupt_it() {
        let mut fight = Fight::lobby();
        run(&mut fight, 5.2, |_| {});
        assert_eq!(fight.antics.bubbles[0].text, BANTER[0].0);
        run(&mut fight, 2.3, |_| {});
        assert_eq!(fight.antics.bubbles[0].text, BANTER[0].1);
        assert!(fight.antics.bubbles[0].from == Speaker::Fighter(1));
        click(&mut fight, Prop::Fighter(0));
        run(&mut fight, 2.3, |_| {});
        assert_eq!(fight.antics.bubbles[0].text, "Was that your big move?");
        click(&mut fight, Prop::Fighter(0));
        click(&mut fight, Prop::Judge);
        run(&mut fight, 2.5, |_| {});
        assert!(fight.antics.bubbles.is_empty());
    }

    #[test]
    fn a_round_leaves_no_time_for_jokes() {
        let mut fight = Fight::new(3);
        for prop in EVERY {
            click(&mut fight, prop);
        }
        assert!(is_quiet(&fight) && fight.antics.ducks.is_empty() && fight.antics.bubbles.is_empty());
        assert!(fight.antics.wish.is_none() && fight.antics.wave.is_none() && fight.motes.is_empty());
    }
}
