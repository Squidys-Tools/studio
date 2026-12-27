//! A shot's `rain`. Bloodshot's particle system says where the drops are
//! (`bloodshot/studio_rain.blood`); this finds what each one has landed on and hands the
//! stage the streaks and splashes to draw. See `docs/bloodshot.md`.

use film::{Anchors, FPS, Film, state_at};
use stage::{Lift, Rain, Splash, Streak};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

const HELPER: &str = include_str!("../bloodshot/studio_rain.blood");

/// The same seed for every film: the sky does not change between renders.
const SEED: u64 = 7;
/// Drops born per second, over an emitter a little larger than the window.
const RATE: u32 = 1700;
const HALF_X: f64 = 950.0;
const HALF_Z: f64 = 700.0;
/// Where drops start, in pt above the window at rest.
const HEIGHT: f64 = 520.0;
/// Fall speed in pt/s, how much it varies, and the slant in x and z.
const SPEED: f64 = 750.0;
const SPEED_RANDOM: f64 = 0.15;
const WIND: [f64; 2] = [0.12, 0.05];
/// A drop lives long enough for the slowest to land and splash.
const LIFE_S: f64 = 1.05;
/// A streak is as long as the drop falls in this time.
const SHUTTER_S: f64 = 1.0 / 40.0;
const SPLASH_S: f64 = 0.18;

/// The window's size in pt, and the twin's pixels per pt.
const WINDOW: [f64; 2] = [1440.0, 900.0];
const TWIN_SCALE: f64 = 2.0;

#[derive(Clone, Copy, Debug)]
struct Particle {
    index: u64,
    position: [f64; 3],
    velocity: [f64; 3],
}

/// The drops of every rainy frame of one render.
#[derive(Default)]
pub(crate) struct Rainfall {
    frames: HashMap<u64, Vec<Particle>>,
}

impl Rainfall {
    /// Ask Bloodshot for the drops of those of `frames` film frames from `first` that rain.
    /// A span without rain needs no Bloodshot.
    pub(crate) fn prepare(
        film: &Film,
        params: &BTreeMap<String, f64>,
        anchors: &Anchors,
        first: u64,
        frames: u64,
    ) -> Result<Rainfall, String> {
        let mut wet = Vec::new();
        for index in first..first + frames {
            let frame = state_at(film, index as f64 / FPS as f64, params, anchors).map_err(|e| e.to_string())?;
            if frame.rain > 0.0 {
                wet.push((index, frame.shot));
            }
        }
        let Some((_, shot)) = wet.first() else { return Ok(Rainfall::default()) };
        let checkout = std::env::var_os("STUDIO_BLOODSHOT").map(PathBuf::from).ok_or_else(|| {
            format!("shot `{shot}` has rain, which needs Bloodshot: set STUDIO_BLOODSHOT to a Bloodshot checkout (docs/bloodshot.md)")
        })?;
        let helper = build(&checkout)?;
        // Warmed up by one life, so it is already raining on the film's first frame.
        let times: Vec<f64> = wet.iter().map(|(index, _)| *index as f64 / FPS as f64 + LIFE_S).collect();
        let drops = run(&helper, &times)?;
        Ok(Rainfall { frames: wet.into_iter().map(|(index, _)| index).zip(drops).collect() })
    }

    pub(crate) fn any(&self) -> bool {
        !self.frames.is_empty()
    }

    /// What the stage draws on one frame: `amount` of the drops, landing on the window at
    /// `window` pt and on the elements raised off it.
    pub(crate) fn frame(&self, index: u64, amount: f64, window: f64, lifts: &[Lift]) -> Rain {
        let Some(drops) = self.frames.get(&index) else { return Rain::default() };
        compose(drops, amount, &surfaces(window, lifts))
    }
}

/// A level rectangle rain lands on, in the stage's world.
#[derive(Clone, Copy, Debug)]
struct Surface {
    y: f64,
    min: [f64; 2],
    max: [f64; 2],
}

/// The window and the raised elements, highest first.
fn surfaces(window: f64, lifts: &[Lift]) -> Vec<Surface> {
    let half = WINDOW.map(|v| v / 2.0);
    let mut out: Vec<Surface> = lifts
        .iter()
        .map(|lift| {
            let [left, top, right, bottom] = lift.border_box.map(|v| v / TWIN_SCALE);
            Surface { y: window + lift.height, min: [left - half[0], top - half[1]], max: [right - half[0], bottom - half[1]] }
        })
        .collect();
    out.push(Surface { y: window, min: [-half[0], -half[1]], max: half });
    out.sort_by(|a, b| b.y.total_cmp(&a.y));
    out
}

/// Whether a drop is one of the `amount` of them that fall, the same ones on every frame.
fn falls(index: u64, amount: f64) -> bool {
    ((index.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 40) as f64) < amount * f64::from(1u32 << 24)
}

fn compose(drops: &[Particle], amount: f64, surfaces: &[Surface]) -> Rain {
    let mut rain = Rain::default();
    for drop in drops.iter().filter(|d| falls(d.index, amount)) {
        let (p, v) = (drop.position, drop.velocity);
        if v[1] >= 0.0 {
            continue;
        }
        let at = |seconds: f64| [p[0] - v[0] * seconds, p[1] - v[1] * seconds, p[2] - v[2] * seconds];
        // It lands on the highest surface its path meets. `since` is how long ago.
        let landing = surfaces.iter().find_map(|s| {
            let since = (s.y - p[1]) / -v[1];
            let hit = at(since);
            let inside = hit[0] >= s.min[0] && hit[0] <= s.max[0] && hit[2] >= s.min[1] && hit[2] <= s.max[1];
            inside.then_some((since, [hit[0], s.y, hit[2]]))
        });
        match landing {
            Some((since, centre)) if since > 0.0 => {
                let k = since / SPLASH_S;
                if k < 1.0 {
                    rain.splashes.push(Splash { centre, radius: 1.5 + 6.0 * k, alpha: 0.35 * (1.0 - k) });
                }
            }
            _ => rain.streaks.push(Streak { head: p, tail: at(SHUTTER_S), alpha: 0.6 }),
        }
    }
    rain
}

/// Copy the helper into the checkout and compile it, unless that build is already there.
fn build(checkout: &Path) -> Result<PathBuf, String> {
    static BUILD: Mutex<()> = Mutex::new(());
    let _one_at_a_time = BUILD.lock().unwrap_or_else(|e| e.into_inner());
    if cfg!(windows) {
        return Err("rain is not set up for Windows yet: Bloodshot needs MSVC there".into());
    }
    if !checkout.join("scripts/bloodshot").is_file() {
        return Err(format!("{} is not a Bloodshot checkout", checkout.display()));
    }
    let checkout = std::fs::canonicalize(checkout).map_err(|e| e.to_string())?;
    let studies = checkout.join("src/examples/studies");
    let source = studies.join("studio_rain.blood");
    let binary = checkout.join("target/studio_rain");
    if std::fs::read_to_string(&source).is_ok_and(|s| s == HELPER) && binary.is_file() {
        return Ok(binary);
    }
    std::fs::create_dir_all(&studies).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(&binary);
    std::fs::write(&source, HELPER).map_err(|e| format!("write {}: {e}", source.display()))?;
    let built = Command::new(checkout.join("scripts/bloodshot"))
        .args(["build", "studio_rain"])
        .current_dir(&checkout)
        .output()
        .map_err(|e| format!("run scripts/bloodshot: {e}"))?;
    if !built.status.success() || !binary.is_file() {
        return Err(format!(
            "Bloodshot could not build the rain helper:\n{}{}",
            String::from_utf8_lossy(&built.stdout),
            String::from_utf8_lossy(&built.stderr)
        ));
    }
    Ok(binary)
}

/// The drops at each of `times`, in seconds on the particle system's clock.
fn run(helper: &Path, times: &[f64]) -> Result<Vec<Vec<Particle>>, String> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let job = std::env::temp_dir().join(format!("studio-rain-{}-{n}.txt", std::process::id()));
    let mut text = format!(
        "{SEED} {RATE} {LIFE_S} {HALF_X} {HALF_Z} {HEIGHT} {SPEED} {SPEED_RANDOM} {} {}\n",
        WIND[0], WIND[1]
    );
    for t in times {
        text.push_str(&format!("{t}\n"));
    }
    std::fs::write(&job, text).map_err(|e| format!("write {}: {e}", job.display()))?;
    let output = Command::new(helper).env("STUDIO_RAIN", &job).output();
    let _ = std::fs::remove_file(&job);
    let output = output.map_err(|e| format!("run {}: {e}", helper.display()))?;
    if !output.status.success() {
        return Err(format!("the rain helper failed: {}", String::from_utf8_lossy(&output.stderr)));
    }
    let frames = parse(&String::from_utf8_lossy(&output.stdout))?;
    if frames.len() != times.len() {
        return Err(format!("the rain helper answered {} of {} frames", frames.len(), times.len()));
    }
    Ok(frames)
}

fn parse(text: &str) -> Result<Vec<Vec<Particle>>, String> {
    let mut frames = Vec::new();
    let mut lines = text.lines();
    let bad = |line: &str| format!("the rain helper wrote a line studio cannot read: `{line}`");
    while let Some(head) = lines.next() {
        let count: usize = head.strip_prefix("f ").and_then(|n| n.parse().ok()).ok_or_else(|| bad(head))?;
        let mut drops = Vec::with_capacity(count);
        for _ in 0..count {
            let line = lines.next().ok_or("the rain helper stopped early")?;
            let mut words = line.split(' ');
            let index = words.next().and_then(|w| w.parse().ok()).ok_or_else(|| bad(line))?;
            let mut values = [0.0f64; 6];
            for value in &mut values {
                *value = words.next().and_then(|w| w.parse().ok()).ok_or_else(|| bad(line))?;
            }
            let [x, y, z, vx, vy, vz] = values;
            drops.push(Particle { index, position: [x, y, z], velocity: [vx, vy, vz] });
        }
        frames.push(drops);
    }
    Ok(frames)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drop_at(position: [f64; 3]) -> Particle {
        Particle { index: 0, position, velocity: [0.0, -750.0, 0.0] }
    }

    /// A 200 x 200 pt element at the window's centre, 60 pt up.
    fn raised() -> Vec<Surface> {
        let lift = Lift {
            rgba: Vec::new(),
            origin: [0, 0],
            size: [0, 0],
            border_box: [1240.0, 700.0, 1640.0, 1100.0],
            height: 60.0,
        };
        surfaces(0.0, &[lift])
    }

    #[test]
    fn a_drop_lands_on_what_is_under_it() {
        let above = compose(&[drop_at([0.0, 200.0, 0.0])], 1.0, &raised());
        assert_eq!((above.streaks.len(), above.splashes.len()), (1, 0));
        // Just through the element's top: it splashes there, not on the window below.
        let on_element = compose(&[drop_at([0.0, 30.0, 0.0])], 1.0, &raised());
        assert_eq!(on_element.splashes[0].centre, [0.0, 60.0, 0.0]);
        // Beside it, at the same height, it is still falling.
        let beside = compose(&[drop_at([300.0, 30.0, 0.0])], 1.0, &raised());
        assert_eq!(beside.streaks.len(), 1);
        let on_window = compose(&[drop_at([300.0, -30.0, 0.0])], 1.0, &raised());
        assert_eq!(on_window.splashes[0].centre, [300.0, 0.0, 0.0]);
        // Long after landing there is nothing left, and past the window it just falls.
        let gone = compose(&[drop_at([300.0, -400.0, 0.0])], 1.0, &raised());
        assert_eq!((gone.streaks.len(), gone.splashes.len()), (0, 0));
        let past = compose(&[drop_at([900.0, -30.0, 0.0])], 1.0, &raised());
        assert_eq!(past.streaks.len(), 1);
    }

    #[test]
    fn the_amount_sets_how_many_drops_fall() {
        let count = |amount| (0..10_000).filter(|&i| falls(i, amount)).count();
        assert_eq!(count(0.0), 0);
        assert_eq!(count(1.0), 10_000);
        assert!((4_900..5_100).contains(&count(0.5)));
    }

    /// With a Bloodshot checkout, the helper answers for every time asked, the same way
    /// each run.
    #[test]
    fn bloodshot_says_where_the_drops_are() {
        let Some(checkout) = std::env::var_os("STUDIO_BLOODSHOT") else { return };
        let helper = build(Path::new(&checkout)).unwrap();
        let drops = run(&helper, &[2.0, 2.5]).unwrap();
        let again = run(&helper, &[2.5]).unwrap();
        assert!(drops[0].len() > 1000, "{}", drops[0].len());
        assert_eq!(format!("{:?}", drops[1]), format!("{:?}", again[0]));
    }
}
