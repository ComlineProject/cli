//! How often something happened in the last seconds, and how long it took.

use std::time::Duration;

/// How many seconds a [`Window`] goes back.
pub const SECONDS: i64 = 10;

/// Every doubling of the time has this many buckets, so that what's read back is
/// within about 3% of what was put in.
const STEPS: u64 = 16;

/// Anything longer counts as this long: about 18 minutes.
const LONGEST: u64 = (1 << 40) - 1;

const BUCKETS: usize = bucket(LONGEST) + 1;

const NANOS: i64 = 1_000_000_000;

/// The bucket for a time in nanoseconds.
const fn bucket(nanos: u64) -> usize {
    if nanos < STEPS {
        return nanos as usize;
    }
    let shift = nanos.ilog2() - STEPS.ilog2();
    ((shift as u64 + 1) * STEPS + (nanos >> shift) % STEPS) as usize
}

/// The middle of a bucket, in nanoseconds.
fn middle(bucket: usize) -> u64 {
    let bucket = bucket as u64;
    if bucket < STEPS {
        return bucket;
    }
    let shift = bucket / STEPS - 1;
    ((STEPS + bucket % STEPS) << shift) + (1 << shift) / 2
}

/// What happened in one second.
#[derive(Debug, Clone)]
struct Second {
    /// Which one, since the trace started.
    number: i64,

    count: u64,

    /// How many of them took how long.
    took: Box<[u32]>,
}

/// The last [`SECONDS`] seconds of one call.
#[derive(Debug, Clone, Default)]
pub struct Window {
    seconds: Vec<Second>,
}

/// What a [`Window`] adds up to.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Recent {
    pub per_second: f64,

    /// Half of them were at least this quick. `None` when none had its time taken.
    pub p50: Option<Duration>,

    /// 99 in 100 of them were.
    pub p99: Option<Duration>,
}

impl Window {
    /// One more, `at` nanoseconds since the trace started.
    pub fn add(&mut self, at: i64, took: Option<Duration>) {
        let number = at.div_euclid(NANOS);
        let found = self.seconds.iter().position(|s| s.number == number);
        let index = found.unwrap_or_else(|| {
            let new = Second {
                number,
                count: 0,
                took: vec![0; BUCKETS].into(),
            };
            if self.seconds.len() < SECONDS as usize {
                self.seconds.push(new);
                return self.seconds.len() - 1;
            }
            // The oldest makes room.
            let oldest = self
                .seconds
                .iter()
                .enumerate()
                .min_by_key(|(_, s)| s.number);
            let (oldest, _) = oldest.expect("a window has seconds");
            self.seconds[oldest] = new;
            oldest
        });

        let second = &mut self.seconds[index];
        second.count += 1;
        if let Some(took) = took {
            let nanos = u64::try_from(took.as_nanos()).unwrap_or(LONGEST);
            second.took[bucket(nanos.min(LONGEST))] += 1;
        }
    }

    /// What it adds up to at `now`, when what happened is known from `since`. Both
    /// are in nanoseconds since the trace started.
    pub fn recent(&self, now: i64, since: i64) -> Recent {
        let current = now.div_euclid(NANOS);
        let first = current - SECONDS + 1;
        let recent = || {
            let seconds = self.seconds.iter();
            seconds.filter(move |s| (first..=current).contains(&s.number))
        };

        // The current second isn't over, and the first may be known only in part.
        // Less than a whole one says nothing of a rate.
        let known = now - since.max(first * NANOS);
        let known = known.max(NANOS) as f64 / NANOS as f64;
        let count: u64 = recent().map(|s| s.count).sum();

        let timed: u64 = recent().flat_map(|s| &*s.took).map(|&n| u64::from(n)).sum();
        let quantile = |percent: u64| {
            let rank = (timed * percent).div_ceil(100);
            let mut seen = 0;
            let found = (0..BUCKETS).find(|&bucket| {
                seen += recent().map(|s| u64::from(s.took[bucket])).sum::<u64>();
                seen >= rank
            });
            Duration::from_nanos(middle(found.unwrap_or(BUCKETS - 1)))
        };
        Recent {
            per_second: count as f64 / known,
            p50: (timed > 0).then(|| quantile(50)),
            p99: (timed > 0).then(|| quantile(99)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_is_read_back_within_a_few_percent() {
        let mut last = 0;
        for power in 0..40 {
            for part in 0..8 {
                let nanos = (1u64 << power) + (part << power) / 8;
                let bucket = bucket(nanos);
                assert!(bucket >= last && bucket < BUCKETS, "{nanos}");
                last = bucket;

                let off = middle(bucket).abs_diff(nanos) as f64 / nanos as f64;
                assert!(off < 0.035, "{nanos} is read back as {}", middle(bucket));
            }
        }
    }

    #[test]
    fn half_are_as_quick_as_the_median() {
        let mut window = Window::default();
        for n in 1..=100 {
            window.add(NANOS / 2, Some(Duration::from_micros(n)));
        }
        let recent = window.recent(NANOS, 0);
        let near = |found: Option<Duration>, micros: f64| {
            let found = found.unwrap().as_nanos() as f64 / 1000.0;
            assert!(
                (found - micros).abs() / micros < 0.04,
                "{found} not {micros}"
            );
        };
        near(recent.p50, 50.0);
        near(recent.p99, 99.0);
    }

    #[test]
    fn a_rate_is_over_the_time_that_is_known() {
        let mut window = Window::default();
        for second in 0..30 {
            for _ in 0..6 {
                window.add(second * NANOS, None);
            }
        }
        // Nine whole seconds and half of the tenth.
        let now = 29 * NANOS + NANOS / 2;
        let recent = window.recent(now, 0);
        assert!((recent.per_second - 60.0 / 9.5).abs() < 0.01);
        assert_eq!(recent.p50, None);

        // Only the last two are known of.
        let mut window = Window::default();
        window.add(now, None);
        assert_eq!(window.recent(now, now - 2 * NANOS).per_second, 0.5);

        // And ten seconds later there's nothing.
        assert_eq!(window.recent(now + 10 * NANOS, 0), Recent::default());
    }

    #[test]
    fn one_that_never_ended_counts_as_the_longest() {
        let mut window = Window::default();
        window.add(0, Some(Duration::MAX));
        let p50 = window.recent(0, 0).p50.unwrap();
        assert!(p50 > Duration::from_secs(1000), "{p50:?}");
    }
}
