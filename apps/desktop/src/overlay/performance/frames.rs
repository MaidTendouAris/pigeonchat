use super::{BARS, Frames, Graph, OverlayMetrics, STEP_US, Timing};
use std::collections::VecDeque;

const WINDOW: i64 = 30_000_000;
const STALE: i64 = 1_500_000;
const MAX_INTERVALS: usize = 4096;
const MAX_CHAINS: usize = 8;

#[derive(Default)]
pub(super) struct History {
    metrics: OverlayMetrics,
    chains: Vec<Chain>,
    sorted: Vec<u32>,
}

struct Chain {
    key: (u16, u64),
    last: i64,
    // (end timestamp, interval), in microseconds. Never mix swap chains.
    intervals: VecDeque<(i64, u32)>,
}

impl History {
    pub(super) fn new(metrics: OverlayMetrics) -> Self {
        Self {
            metrics,
            ..Default::default()
        }
    }

    pub(super) fn lost(&mut self) -> Frames {
        self.chains.clear();
        self.sorted.clear();
        Frames::Lost
    }

    #[cfg(test)]
    pub(super) fn interval_count(&self) -> usize {
        self.chains.iter().map(|c| c.intervals.len()).sum()
    }

    pub(super) fn push(&mut self, key: (u16, u64), time: i64) {
        let Some(chain) = self.chains.iter_mut().find(|c| c.key == key) else {
            if self.chains.len() == MAX_CHAINS {
                let oldest = self
                    .chains
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, c)| c.last)
                    .unwrap()
                    .0;
                self.chains.swap_remove(oldest);
            }
            self.chains.push(Chain {
                key,
                last: time,
                intervals: VecDeque::new(),
            });
            return;
        };
        let dt = time - chain.last;
        if dt <= 0 {
            return;
        }
        chain.last = time;
        if dt > STALE {
            chain.intervals.clear();
            return;
        }
        if chain.intervals.len() == MAX_INTERVALS {
            chain.intervals.pop_front();
        }
        chain.intervals.push_back((time, dt as u32));
    }

    pub(super) fn sample(&mut self, now: i64) -> Frames {
        self.chains.retain(|c| now - c.last <= STALE);
        // Prefer the most active chain of the last second. A video or second
        // viewport in the same PID must not double the game's reported FPS.
        let Some(chain) = self
            .chains
            .iter_mut()
            .filter(|c| !c.intervals.is_empty())
            .max_by_key(|c| {
                (
                    c.intervals
                        .iter()
                        .rev()
                        .take_while(|(t, _)| now - t < 1_000_000)
                        .count(),
                    c.last,
                )
            })
        else {
            return Frames::NoPresents;
        };
        while chain
            .intervals
            .front()
            .is_some_and(|(t, _)| chain.last - t > WINDOW)
        {
            chain.intervals.pop_front();
        }
        let metrics = self.metrics;
        let mut graph = Graph::default();
        if metrics.graph {
            // Anchor the strip to sampling time, including empty time after a stall.
            graph.last = now;
            graph.chain = chain.key;
        }
        let mut recent = (0u64, 0u64);
        let mut total = 0u64;
        let lows = metrics.low_1 || metrics.low_01;
        let lookback = if metrics.average || lows {
            WINDOW + 1
        } else if metrics.graph {
            BARS as i64 * STEP_US
        } else if metrics.fps {
            1_000_000
        } else {
            0
        };
        self.sorted.clear();
        for &(end, interval) in chain.intervals.iter().rev() {
            let age = chain.last - end;
            if age >= lookback {
                break;
            }
            if age < 1_000_000 {
                recent.0 += 1;
                recent.1 += u64::from(interval);
            }
            if metrics.graph {
                let bin = (now / STEP_US - end / STEP_US) as usize;
                if bin < BARS {
                    let slot = &mut graph.peaks[BARS - 1 - bin];
                    *slot = (*slot).max((interval * 6).div_ceil(1000).min(255) as u8);
                }
            }
            total += u64::from(interval);
            if lows {
                self.sorted.push(interval);
            }
        }
        // Only the slowest tail contributes to either Low. Partition in
        // linear time, then order at most 41 intervals, never the whole log.
        let count = self.sorted.len();
        if count >= 100 {
            let n = count.div_ceil(100);
            self.sorted.select_nth_unstable_by(n - 1, |a, b| b.cmp(a));
            if metrics.low_01 && count >= 1000 {
                self.sorted[..n].select_nth_unstable_by(count.div_ceil(1000) - 1, |a, b| b.cmp(a));
            }
        }
        let rate = |count: u64, total: u64| ((count * 1_000_000 + total / 2) / total) as u32;
        let slowest = |divisor: usize| {
            let n = self.sorted.len().div_ceil(divisor);
            (self.sorted.len() >= divisor).then(|| {
                rate(
                    n as u64,
                    self.sorted[..n].iter().map(|&t| u64::from(t)).sum(),
                )
            })
        };
        Frames::Live(Timing {
            fps: if metrics.fps {
                rate(recent.0, recent.1)
            } else {
                0
            },
            last_us: if metrics.frame_time {
                chain.intervals.back().unwrap().1
            } else {
                0
            },
            average: if metrics.average {
                rate(chain.intervals.len() as u64, total)
            } else {
                0
            },
            low_1: if metrics.low_1 { slowest(100) } else { None },
            low_01: if metrics.low_01 { slowest(1000) } else { None },
            graph,
        })
    }
}
