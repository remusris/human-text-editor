//! The pre-roll / debounce state machine, with no I/O and no threads.
//!
//! A [`Segmenter`] is fed timestamped chunks of media in arrival order
//! (audio callback buffers, video frames) and keystroke times. It keeps the
//! last `pre_roll` of chunks in a ring. A keystroke opens a segment starting
//! `pre_roll` earlier (or at the oldest data it still has); each further
//! keystroke moves the segment's deadline to `keystroke + debounce`. The
//! first chunk that reaches the deadline closes the segment.
//!
//! Two clocks race here: keystrokes are stamped by the input stack, chunks by
//! the capture device, and each is delivered on its own thread with its own
//! latency. Nothing below assumes they arrive in timestamp order relative to
//! each other.

use crate::ClipRef;
use std::collections::VecDeque;
use std::time::Duration;

/// A piece of media covering `start_ns..end_ns` on the uptime clock.
pub trait Chunk: Clone {
    fn start_ns(&self) -> u64;
    fn end_ns(&self) -> u64;
}

/// Extra history kept beyond `pre_roll`, so that a keystroke stamped a little
/// before the newest chunk (it took a while to be delivered) still gets its
/// full pre-roll.
const RING_SLACK_NS: u64 = 250_000_000;

/// Longest a single segment may grow. Unbroken typing (or a held key
/// auto-repeating) never lets the debounce expire; without a cap the open
/// segment would sit in memory indefinitely and one file would hold it all.
/// The keystroke that crosses the cap starts a fresh segment instead.
pub const MAX_SEGMENT: Duration = Duration::from_secs(30);

pub struct Segmenter<C> {
    pre_roll_ns: u64,
    debounce_ns: u64,
    max_segment_ns: u64,
    next_id: u64,
    ring: VecDeque<C>,
    open: Option<Open<C>>,
}

struct Open<C> {
    id: u64,
    start_ns: u64,
    deadline_ns: u64,
    keystrokes_ns: Vec<u64>,
    chunks: Vec<C>,
}

/// A segment that is done growing, ready to be written out.
#[derive(Clone, Debug, PartialEq)]
pub struct Closed<C> {
    pub id: u64,
    /// Nominal start: what every [`ClipRef::offset_ms`] handed out for this
    /// segment is relative to. The first chunk may begin slightly before it
    /// (it straddles the start) or after it (capture had only just begun).
    pub start_ns: u64,
    /// Nominal end: last keystroke + debounce, or where the data stopped if
    /// the segment was cut short.
    pub end_ns: u64,
    /// Ascending.
    pub keystrokes_ns: Vec<u64>,
    /// In arrival order; every chunk overlaps `start_ns..end_ns`.
    pub chunks: Vec<C>,
}

impl<C> Closed<C> {
    pub fn duration_ms(&self) -> u32 {
        ns_to_ms(self.end_ns.saturating_sub(self.start_ns))
    }

    pub fn keystroke_offsets_ms(&self) -> Vec<u32> {
        self.keystrokes_ns
            .iter()
            .map(|t| ns_to_ms(t.saturating_sub(self.start_ns)))
            .collect()
    }
}

/// What a keystroke did.
#[derive(Debug)]
pub struct Keystroke<C> {
    /// Where the keystroke sits; valid immediately, before any more media
    /// has arrived.
    pub clip: ClipRef,
    /// A previous segment this keystroke forced closed: either chunks
    /// stopped arriving so nothing closed it on time, or it had reached
    /// [`MAX_SEGMENT`].
    pub closed: Option<Closed<C>>,
}

impl<C: Chunk> Segmenter<C> {
    pub fn new(pre_roll: Duration, debounce: Duration, first_id: u64) -> Self {
        Self {
            pre_roll_ns: pre_roll.as_nanos() as u64,
            debounce_ns: debounce.as_nanos() as u64,
            max_segment_ns: MAX_SEGMENT.as_nanos() as u64,
            next_id: first_id,
            ring: VecDeque::new(),
            open: None,
        }
    }

    /// A key was pressed at `t_ns`.
    pub fn keystroke(&mut self, t_ns: u64) -> Keystroke<C> {
        let mut closed = None;
        if let Some(open) = &mut self.open {
            let full = t_ns.saturating_sub(open.start_ns) >= self.max_segment_ns;
            if t_ns <= open.deadline_ns && !full {
                open.deadline_ns = open.deadline_ns.max(t_ns + self.debounce_ns);
                open.keystrokes_ns.push(t_ns);
                let clip = ClipRef {
                    segment: open.id,
                    offset_ms: ns_to_ms(t_ns.saturating_sub(open.start_ns)),
                };
                return Keystroke { clip, closed: None };
            }
            // Either the segment is full, or it is past its deadline and no
            // chunk came to close it (the device stalled). Close it with
            // what it has and start afresh.
            closed = self.close_at_data_end();
        }

        // Start one pre-roll back, but not before the data we still hold, and
        // never after the keystroke itself.
        let start_ns = match self.ring.front() {
            Some(oldest) => t_ns
                .saturating_sub(self.pre_roll_ns)
                .max(oldest.start_ns())
                .min(t_ns),
            None => t_ns,
        };
        let id = self.next_id;
        self.next_id += 1;
        let chunks = self
            .ring
            .iter()
            .filter(|c| c.end_ns() > start_ns)
            .cloned()
            .collect();
        self.open = Some(Open {
            id,
            start_ns,
            deadline_ns: t_ns + self.debounce_ns,
            keystrokes_ns: vec![t_ns],
            chunks,
        });
        let clip = ClipRef {
            segment: id,
            offset_ms: ns_to_ms(t_ns - start_ns),
        };
        Keystroke { clip, closed }
    }

    /// New media arrived. Returns the open segment if this chunk completed it.
    pub fn push(&mut self, chunk: C) -> Option<Closed<C>> {
        let newest_end = chunk.end_ns();
        let keep_ns = self.pre_roll_ns + RING_SLACK_NS;
        self.ring.push_back(chunk.clone());
        while self
            .ring
            .front()
            .is_some_and(|c| c.end_ns().saturating_add(keep_ns) <= newest_end)
        {
            self.ring.pop_front();
        }

        let open = self.open.as_mut()?;
        if chunk.start_ns() >= open.deadline_ns {
            // Entirely after the segment.
            return self.close_at(None);
        }
        if chunk.end_ns() > open.start_ns {
            open.chunks.push(chunk);
        }
        if newest_end >= open.deadline_ns {
            return self.close_at(None);
        }
        None
    }

    /// Close the open segment now, wherever its data ends. For shutdown and
    /// for turning a device off.
    pub fn flush(&mut self) -> Option<Closed<C>> {
        self.close_at_data_end()
    }

    /// Forget buffered pre-roll (the device was stopped; what is in the ring
    /// will be stale by the time it restarts). Does not touch an open segment.
    pub fn clear_ring(&mut self) {
        self.ring.clear();
    }

    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// End time of the most recent chunk still buffered.
    pub fn newest_ns(&self) -> Option<u64> {
        self.ring.back().map(|c| c.end_ns())
    }

    /// The id the next opened segment will get.
    pub fn next_id(&self) -> u64 {
        self.next_id
    }

    fn close_at_data_end(&mut self) -> Option<Closed<C>> {
        let open = self.open.as_ref()?;
        let data_end = open
            .chunks
            .last()
            .map_or(open.start_ns, |c| c.end_ns())
            .clamp(open.start_ns, open.deadline_ns);
        self.close_at(Some(data_end))
    }

    /// `end_ns`: `None` closes at the deadline.
    fn close_at(&mut self, end_ns: Option<u64>) -> Option<Closed<C>> {
        let mut open = self.open.take()?;
        open.keystrokes_ns.sort_unstable();
        Some(Closed {
            id: open.id,
            start_ns: open.start_ns,
            end_ns: end_ns.unwrap_or(open.deadline_ns),
            keystrokes_ns: open.keystrokes_ns,
            chunks: open.chunks,
        })
    }
}

pub(crate) fn ns_to_ms(ns: u64) -> u32 {
    ((ns + 500_000) / 1_000_000).min(u32::MAX as u64) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: u64 = 1_000_000;

    #[derive(Clone, Debug, PartialEq)]
    struct T(u64, u64);

    impl Chunk for T {
        fn start_ns(&self) -> u64 {
            self.0
        }
        fn end_ns(&self) -> u64 {
            self.1
        }
    }

    fn seg() -> Segmenter<T> {
        Segmenter::new(Duration::from_millis(1000), Duration::from_millis(250), 1)
    }

    /// Feed contiguous 10 ms chunks covering `from_ms..to_ms`; collect closes.
    fn feed(s: &mut Segmenter<T>, from_ms: u64, to_ms: u64) -> Vec<Closed<T>> {
        let mut closed = Vec::new();
        let mut t = from_ms;
        while t < to_ms {
            closed.extend(s.push(T(t * MS, (t + 10) * MS)));
            t += 10;
        }
        closed
    }

    fn span_ms(c: &Closed<T>) -> (u64, u64) {
        (
            c.chunks.first().unwrap().0 / MS,
            c.chunks.last().unwrap().1 / MS,
        )
    }

    #[test]
    fn nothing_is_kept_without_a_keystroke() {
        let mut s = seg();
        assert!(feed(&mut s, 0, 10_000).is_empty());
        assert!(!s.is_open());
        // The ring holds the pre-roll plus slack, not the whole history.
        assert!(s.ring.len() <= 126, "{}", s.ring.len());
        assert_eq!(s.newest_ns(), Some(10_000 * MS));
    }

    #[test]
    fn segment_starts_one_pre_roll_before_the_keystroke_and_ends_after_debounce() {
        let mut s = seg();
        feed(&mut s, 0, 5_000);
        let k = s.keystroke(5_000 * MS);
        assert_eq!(
            k.clip,
            ClipRef {
                segment: 1,
                offset_ms: 1000
            }
        );
        assert!(k.closed.is_none());

        let closed = feed(&mut s, 5_000, 6_000);
        assert_eq!(closed.len(), 1);
        let c = &closed[0];
        assert_eq!(c.id, 1);
        assert_eq!(c.start_ns, 4_000 * MS);
        assert_eq!(c.end_ns, 5_250 * MS);
        assert_eq!(c.duration_ms(), 1250);
        assert_eq!(c.keystroke_offsets_ms(), vec![1000]);
        // Pre-roll is bounded to 1 s even though 5 s of audio went by.
        assert_eq!(span_ms(c), (4_000, 5_250));
        assert!(!s.is_open());
    }

    #[test]
    fn keystrokes_within_the_debounce_share_a_segment_and_extend_it() {
        let mut s = seg();
        feed(&mut s, 0, 2_000);
        let a = s.keystroke(2_000 * MS);
        let mut closed = feed(&mut s, 2_000, 2_200);
        let b = s.keystroke(2_200 * MS); // 200 ms later: same segment
        closed.extend(feed(&mut s, 2_200, 2_440));
        let c = s.keystroke(2_440 * MS); // 240 ms after b, 440 after a
        assert!(closed.is_empty(), "closed early: {closed:?}");
        closed.extend(feed(&mut s, 2_440, 3_500));

        assert_eq!((a.clip.segment, b.clip.segment, c.clip.segment), (1, 1, 1));
        assert_eq!(
            (a.clip.offset_ms, b.clip.offset_ms, c.clip.offset_ms),
            (1000, 1200, 1440)
        );
        assert_eq!(closed.len(), 1);
        assert_eq!(closed[0].start_ns, 1_000 * MS);
        assert_eq!(closed[0].end_ns, 2_690 * MS); // last key + 250
        assert_eq!(closed[0].keystroke_offsets_ms(), vec![1000, 1200, 1440]);
        assert_eq!(span_ms(&closed[0]), (1_000, 2_690));
    }

    #[test]
    fn a_gap_longer_than_the_debounce_yields_two_segments_each_with_pre_roll() {
        let mut s = seg();
        feed(&mut s, 0, 3_000);
        let a = s.keystroke(3_000 * MS);
        let mut closed = feed(&mut s, 3_000, 3_400);
        assert_eq!(closed.len(), 1, "first segment closes 250 ms after the key");
        let b = s.keystroke(3_400 * MS); // 400 ms gap
        closed.extend(feed(&mut s, 3_400, 4_000));

        assert_eq!(
            a.clip,
            ClipRef {
                segment: 1,
                offset_ms: 1000
            }
        );
        assert_eq!(
            b.clip,
            ClipRef {
                segment: 2,
                offset_ms: 1000
            }
        );
        assert_eq!(closed.len(), 2);
        assert_eq!(
            (closed[0].start_ns, closed[0].end_ns),
            (2_000 * MS, 3_250 * MS)
        );
        // The second segment's pre-roll overlaps the first segment's tail.
        assert_eq!(
            (closed[1].start_ns, closed[1].end_ns),
            (2_400 * MS, 3_650 * MS)
        );
        assert_eq!(span_ms(&closed[1]), (2_400, 3_650));
    }

    #[test]
    fn pre_roll_is_limited_to_the_data_that_exists() {
        let mut s = seg();
        feed(&mut s, 0, 300); // capture has only been running 300 ms
        let k = s.keystroke(300 * MS);
        assert_eq!(
            k.clip,
            ClipRef {
                segment: 1,
                offset_ms: 300
            }
        );
        let closed = feed(&mut s, 300, 700);
        assert_eq!(closed[0].start_ns, 0);
        assert_eq!(span_ms(&closed[0]), (0, 550));
    }

    #[test]
    fn keystroke_with_an_empty_ring_starts_at_the_keystroke() {
        let mut s = seg();
        let k = s.keystroke(7_000 * MS);
        assert_eq!(
            k.clip,
            ClipRef {
                segment: 1,
                offset_ms: 0
            }
        );
        // Data begins arriving afterwards.
        let closed = feed(&mut s, 7_020, 7_400);
        assert_eq!(closed.len(), 1);
        assert_eq!(closed[0].start_ns, 7_000 * MS);
        assert_eq!(closed[0].end_ns, 7_250 * MS);
        assert_eq!(span_ms(&closed[0]), (7_020, 7_250));
    }

    #[test]
    fn keystroke_older_than_all_buffered_data_never_gets_a_negative_offset() {
        let mut s = seg();
        feed(&mut s, 1_000, 1_100);
        let k = s.keystroke(900 * MS); // stamped before capture produced anything
        assert_eq!(k.clip.offset_ms, 0);
        let closed = feed(&mut s, 1_100, 1_300);
        assert_eq!(closed[0].start_ns, 900 * MS);
        assert_eq!(closed[0].end_ns, 1_150 * MS);
    }

    #[test]
    fn keystroke_slightly_ahead_of_the_newest_chunk() {
        // The key event beat the audio callback: its timestamp is 30 ms past
        // the end of the newest chunk.
        let mut s = seg();
        feed(&mut s, 0, 2_000);
        let k = s.keystroke(2_030 * MS);
        assert_eq!(
            k.clip,
            ClipRef {
                segment: 1,
                offset_ms: 1000
            }
        );
        let closed = feed(&mut s, 2_000, 2_500);
        assert_eq!(closed.len(), 1);
        assert_eq!(
            (closed[0].start_ns, closed[0].end_ns),
            (1_030 * MS, 2_280 * MS)
        );
        assert_eq!(span_ms(&closed[0]), (1_030, 2_280));
    }

    #[test]
    fn keystroke_slightly_behind_the_newest_chunk_still_gets_full_pre_roll() {
        // The key event was delivered late: 40 ms of newer audio is already in.
        let mut s = seg();
        feed(&mut s, 0, 3_040);
        let k = s.keystroke(3_000 * MS);
        assert_eq!(
            k.clip,
            ClipRef {
                segment: 1,
                offset_ms: 1000
            }
        );
        let closed = feed(&mut s, 3_040, 3_400);
        assert_eq!(
            (closed[0].start_ns, closed[0].end_ns),
            (2_000 * MS, 3_250 * MS)
        );
        assert_eq!(span_ms(&closed[0]), (2_000, 3_250));
    }

    #[test]
    fn keystroke_arriving_just_after_its_segment_closed_opens_a_new_one() {
        // Key B is stamped inside A's debounce window but is delivered after
        // the chunk that closed A. It cannot rejoin A; it gets its own segment.
        let mut s = seg();
        feed(&mut s, 0, 1_000);
        let a = s.keystroke(1_000 * MS);
        let closed = feed(&mut s, 1_000, 1_260);
        assert_eq!(closed.len(), 1);
        let b = s.keystroke(1_240 * MS);
        assert_eq!(a.clip.segment, 1);
        assert_eq!(
            b.clip,
            ClipRef {
                segment: 2,
                offset_ms: 1000
            }
        );
        let closed = feed(&mut s, 1_260, 1_600);
        assert_eq!(
            (closed[0].start_ns, closed[0].end_ns),
            (240 * MS, 1_490 * MS)
        );
    }

    #[test]
    fn out_of_order_keystrokes_are_sorted_and_clamped() {
        let mut s = seg();
        feed(&mut s, 0, 2_000);
        s.keystroke(2_000 * MS);
        let late = s.keystroke(1_990 * MS); // delivered second, stamped first
        assert_eq!(
            late.clip,
            ClipRef {
                segment: 1,
                offset_ms: 990
            }
        );
        let closed = feed(&mut s, 2_000, 2_400);
        assert_eq!(closed[0].keystroke_offsets_ms(), vec![990, 1000]);
        // The deadline never moves backwards.
        assert_eq!(closed[0].end_ns, 2_250 * MS);
    }

    #[test]
    fn chunk_granularity_at_both_edges() {
        // 100 ms chunks (like sparse video frames): the chunk straddling the
        // start is kept, the chunk reaching the deadline is kept and closes
        // the segment, later chunks are not included.
        let mut s = seg();
        for i in 0..30 {
            assert!(s.push(T(i * 100 * MS, (i + 1) * 100 * MS)).is_none());
        }
        s.keystroke(3_050 * MS); // start 2_050, deadline 3_300
        let mut closed = Vec::new();
        for i in 30..40 {
            closed.extend(s.push(T(i * 100 * MS, (i + 1) * 100 * MS)));
        }
        assert_eq!(closed.len(), 1);
        assert_eq!(span_ms(&closed[0]), (2_000, 3_300));
        assert_eq!(
            (closed[0].start_ns, closed[0].end_ns),
            (2_050 * MS, 3_300 * MS)
        );
    }

    #[test]
    fn a_chunk_entirely_after_the_deadline_closes_without_being_included() {
        // Frames with gaps between them: nothing covers the deadline itself.
        let mut s = seg();
        s.push(T(900 * MS, 910 * MS));
        s.keystroke(1_000 * MS); // deadline 1_250
        assert!(s.push(T(1_100 * MS, 1_110 * MS)).is_none());
        let closed = s.push(T(1_300 * MS, 1_310 * MS)).expect("closes");
        assert_eq!(
            closed.chunks,
            vec![T(900 * MS, 910 * MS), T(1_100 * MS, 1_110 * MS)]
        );
        assert_eq!(closed.end_ns, 1_250 * MS);
        // ...and that late chunk is pre-roll for whatever comes next.
        let k = s.keystroke(1_320 * MS);
        assert_eq!(k.clip.segment, 2);
        let closed = s.flush().unwrap();
        assert_eq!(closed.chunks.last(), Some(&T(1_300 * MS, 1_310 * MS)));
    }

    #[test]
    fn flush_closes_an_open_segment_where_the_data_ends() {
        let mut s = seg();
        feed(&mut s, 0, 1_000);
        s.keystroke(1_000 * MS);
        feed(&mut s, 1_000, 1_100);
        let closed = s.flush().expect("open segment");
        assert_eq!((closed.start_ns, closed.end_ns), (0, 1_100 * MS));
        assert_eq!(closed.keystroke_offsets_ms(), vec![1000]);
        assert!(!s.is_open());
        assert!(s.flush().is_none());
    }

    #[test]
    fn flush_with_no_data_at_all_gives_an_empty_segment() {
        let mut s = seg();
        s.keystroke(500 * MS);
        let closed = s.flush().unwrap();
        assert!(closed.chunks.is_empty());
        assert_eq!((closed.start_ns, closed.end_ns), (500 * MS, 500 * MS));
    }

    #[test]
    fn a_stalled_device_does_not_hold_a_segment_open_forever() {
        let mut s = seg();
        feed(&mut s, 0, 1_000);
        let a = s.keystroke(1_000 * MS);
        feed(&mut s, 1_000, 1_050);
        // ...the device stops delivering. Ten seconds later, another key.
        let b = s.keystroke(11_000 * MS);
        let stale = b.closed.expect("the stale segment is handed back");
        assert_eq!(stale.id, a.clip.segment);
        assert_eq!((stale.start_ns, stale.end_ns), (0, 1_050 * MS));
        assert_eq!(b.clip.segment, 2);
        // The ring only holds data from ten seconds ago; the new segment
        // starts at the pre-roll boundary and simply has nothing in it yet.
        assert_eq!(b.clip.offset_ms, 1000);
        let closed = s.flush().unwrap();
        assert!(closed.chunks.is_empty());
    }

    #[test]
    fn unbroken_typing_is_split_at_the_segment_cap() {
        let mut s = seg();
        feed(&mut s, 0, 1_000);
        let mut closed = Vec::new();
        let mut segments = Vec::new();
        // A key every 100 ms for 70 s: the debounce never expires.
        let mut t = 1_000;
        while t < 71_000 {
            let k = s.keystroke(t * MS);
            segments.push(k.clip.segment);
            closed.extend(k.closed);
            closed.extend(feed(&mut s, t, t + 100));
            t += 100;
        }
        closed.extend(s.flush());

        assert_eq!(closed.len(), 3);
        segments.dedup();
        assert_eq!(segments, vec![1, 2, 3]);
        // First segment: pre-roll from 0, capped 30 s later.
        assert_eq!((closed[0].start_ns, closed[0].end_ns), (0, 30_000 * MS));
        // The keystroke at 30 s opened the next one, with its own pre-roll,
        // so nothing between segments is lost.
        assert_eq!(closed[1].start_ns, 29_000 * MS);
        assert_eq!(closed[1].keystroke_offsets_ms()[0], 1000);
        assert_eq!(span_ms(&closed[1]), (29_000, 59_000));
        assert_eq!(closed[2].start_ns, 58_000 * MS);
        let total: usize = closed.iter().map(|c| c.keystrokes_ns.len()).sum();
        assert_eq!(total, 700, "every keystroke is in exactly one segment");
    }

    #[test]
    fn ids_increase_monotonically_from_the_configured_first_id() {
        let mut s: Segmenter<T> =
            Segmenter::new(Duration::from_millis(1000), Duration::from_millis(250), 42);
        assert_eq!(s.next_id(), 42);
        let mut ids = Vec::new();
        let mut t = 0;
        for _ in 0..5 {
            feed(&mut s, t, t + 500);
            ids.push(s.keystroke((t + 500) * MS).clip.segment);
            feed(&mut s, t + 500, t + 1_000);
            t += 1_000;
        }
        assert_eq!(ids, vec![42, 43, 44, 45, 46]);
        assert_eq!(s.next_id(), 47);
    }

    #[test]
    fn clear_ring_drops_stale_pre_roll() {
        let mut s = seg();
        feed(&mut s, 0, 1_000);
        s.clear_ring();
        assert_eq!(s.newest_ns(), None);
        let k = s.keystroke(60_000 * MS);
        assert_eq!(k.clip.offset_ms, 0);
    }

    #[test]
    fn rounding_of_offsets() {
        assert_eq!(ns_to_ms(0), 0);
        assert_eq!(ns_to_ms(499_999), 0);
        assert_eq!(ns_to_ms(500_000), 1);
        assert_eq!(ns_to_ms(u64::MAX - 1_000_000), u32::MAX);
    }
}
