//! How long a transfer still takes. Time goes into two things: moving the bytes, and opening,
//! checking and closing each file. Dividing what is left by the current speed ignores the second
//! one, so a run of tiny files makes a big download look like it takes days. This learns what a
//! megabyte and what a file cost from the last minute or so, and counts both.

/// Nothing is shown before this much time was watched.
const WARM_UP: f64 = 3.0;
/// Old seconds lose weight, about half after this long.
const HALF_LIFE: f64 = 40.0;
/// Without any movement for this long there is nothing sensible to say.
const STALLED: f64 = 15.0;
const MB: f64 = 1e6;
/// Assumed until something else is seen, unless an earlier transfer with the same computer showed
/// better: 50 MB/s, and 100 files a second. They weigh as much as
/// one second with one megabyte or one file, so a few real ones replace them.
const GUESS: Costs = Costs { mb: 0.02, file: 0.01 };

/// Seconds that one megabyte and one file take.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Costs {
    mb: f64,
    file: f64,
}

#[derive(Debug, Clone, Default)]
pub struct Eta {
    /// Collected until a full second has passed: bytes arrive in bursts.
    dt: f64,
    bytes: u64,
    files: u32,
    /// Weighted sums for seconds = a * megabytes + b * files.
    mm: f64,
    ff: f64,
    mf: f64,
    ms: f64,
    fs: f64,
    watched: f64,
    still: f64,
    shown: Option<f64>,
    before: Option<Costs>,
}

impl Eta {
    /// Start from what the last transfer with this computer cost. Ignored once this one is running.
    pub fn expect(&mut self, c: Option<&Costs>) {
        if self.before.is_none() && self.watched == 0.0 {
            self.before = c.copied();
        }
    }

    /// What this transfer taught, once it was watched long enough.
    pub fn learned(&self) -> Option<Costs> {
        (self.watched >= WARM_UP).then(|| self.costs())
    }

    /// Called a few times a second while the transfer runs. Returns the seconds left.
    pub fn tick(&mut self, dt: f64, bytes: u64, files: u32, bytes_left: u64, files_left: u32) -> Option<u64> {
        self.dt += dt;
        self.bytes += bytes;
        self.files += files;
        self.still = if bytes > 0 || files > 0 { 0.0 } else { self.still + dt };
        if let Some(s) = &mut self.shown {
            *s = (*s - dt).max(0.0);
        }
        if self.dt >= 1.0 {
            self.learn();
            let c = self.costs();
            let now = c.mb * bytes_left as f64 / MB + c.file * f64::from(files_left);
            if now.is_finite() {
                let before = self.shown.unwrap_or(now);
                // Follow slowly, so the number counts down instead of jumping around, but catch up
                // when it is far off.
                let far = (now - before).abs() > 0.5 * before.max(10.0);
                self.shown = Some(before + (now - before) * if far { 0.3 } else { 0.1 });
            }
        }
        if self.still > STALLED || self.watched < WARM_UP {
            return None;
        }
        self.shown.map(|s| s.round() as u64)
    }

    fn learn(&mut self) {
        let (s, m, f) = (self.dt, self.bytes as f64 / MB, f64::from(self.files));
        let keep = 0.5f64.powf(s / HALF_LIFE);
        for (sum, add) in [(&mut self.mm, m * m), (&mut self.ff, f * f), (&mut self.mf, m * f), (&mut self.ms, m * s), (&mut self.fs, f * s)] {
            *sum = *sum * keep + add;
        }
        self.watched += s;
        (self.dt, self.bytes, self.files) = (0.0, 0, 0);
    }

    fn costs(&self) -> Costs {
        let guess = self.before.unwrap_or(GUESS);
        let (mm, ff) = (self.mm + 1.0, self.ff + 1.0);
        let (ms, fs) = (self.ms + guess.mb, self.fs + guess.file);
        let det = mm * ff - self.mf * self.mf;
        let (mut a, mut b) = ((ms * ff - fs * self.mf) / det, (fs * mm - ms * self.mf) / det);
        // Nothing takes less than no time: then the other one explains everything.
        if a < 0.0 {
            (a, b) = (0.0, fs / ff);
        } else if b < 0.0 {
            (a, b) = (ms / mm, 0.0);
        }
        Costs { mb: a, file: b }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Copies `files` at `mb_s` with a fixed cost for each, and compares every estimate after a
    /// while with the time it really took from there.
    fn worst(files: &[u64], mb_s: f64, per_file: f64, after: f64) -> f64 {
        let cost = |b: u64| b as f64 / MB / mb_s + per_file;
        let total: f64 = files.iter().map(|&b| cost(b)).sum();
        let (mut eta, mut at, mut i, mut into) = (Eta::default(), 0.0, 0, 0.0);
        let (mut bytes_left, mut files_left) = (files.iter().sum::<u64>(), files.len() as u32);
        let mut worst: f64 = 0.0;
        while i < files.len() {
            let (mut left, mut bytes, mut done) = (0.2f64, 0u64, 0);
            while i < files.len() && left > 0.0 {
                let all = cost(files[i]);
                let step = left.min(all - into);
                let moved = |t: f64| ((t - per_file).max(0.0) * mb_s * MB) as u64;
                bytes += moved(into + step) - moved(into);
                into += step;
                left -= step;
                if into >= all - 1e-9 {
                    (i, into, done) = (i + 1, 0.0, done + 1);
                }
            }
            at += 0.2;
            (bytes_left, files_left) = (bytes_left.saturating_sub(bytes), files_left - done);
            let says = eta.tick(0.2, bytes, done, bytes_left, files_left);
            let really = total - at;
            if at > after && really > 20.0 {
                worst = worst.max((says.expect("says something") as f64 - really).abs() / really);
            }
        }
        worst
    }

    #[test]
    fn tiny_files_first_do_not_make_the_big_rest_look_endless() {
        // 4000 files of 4 KB, and then 20 GB in big ones. By the speed alone this would say 20 hours.
        let mut files = vec![4_000; 4000];
        files.extend(vec![100_000_000; 200]);
        let w = worst(&files, 80.0, 0.02, 10.0);
        assert!(w < 0.8, "{w}");
    }

    #[test]
    fn steady_transfers_are_estimated_closely() {
        assert!(worst(&vec![1_000_000; 20_000], 80.0, 0.01, 10.0) < 0.06);
        assert!(worst(&[50_000_000_000], 110.0, 0.0, 10.0) < 0.06);
        assert!(worst(&vec![2_000; 30_000], 80.0, 0.005, 10.0) < 0.06);
    }

    /// Tiny files say nothing about the speed of the network, but the last transfer does.
    #[test]
    fn the_last_transfer_helps_the_next_one() {
        let mut first = Eta::default();
        for _ in 0..100 {
            first.tick(0.2, 2_000_000, 0, 1 << 40, 10); // 10 MB/s
        }
        let learned = first.learned();
        let start = |c: Option<&Costs>| {
            let mut e = Eta::default();
            e.expect(c);
            (0..25).map(|_| e.tick(0.2, 4_000, 1, 1_000_000_000, 10)).last().unwrap().unwrap()
        };
        assert!((90..=112).contains(&start(learned.as_ref())), "{}", start(learned.as_ref()));
        assert!(start(None) < 40);
    }

    #[test]
    fn it_says_nothing_at_first_and_when_nothing_moves() {
        let mut e = Eta::default();
        assert_eq!(e.tick(0.2, 1_000_000, 0, 1 << 30, 1), None);
        for _ in 0..50 {
            e.tick(0.2, 1_000_000, 0, 1 << 30, 1);
        }
        assert!(e.tick(0.2, 1_000_000, 0, 1 << 30, 1).is_some());
        for _ in 0..80 {
            e.tick(0.2, 0, 0, 1 << 30, 1);
        }
        assert_eq!(e.tick(0.2, 0, 0, 1 << 30, 1), None);
    }
}
