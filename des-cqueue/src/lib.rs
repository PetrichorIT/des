#![deny(unused_must_use)]
#![warn(clippy::pedantic)]
#![warn(
    missing_docs,
    missing_debug_implementations,
    unreachable_pub,
    clippy::dbg_macro
)]
//! An implementation of a calendar queue to speed up simulation execution times.

use std::{
    alloc::Global, collections::VecDeque, fmt::Debug, marker::PhantomData, ops::Rem, time::Duration,
};

mod alloc;
mod linked_list;

pub(crate) use alloc::CQueueAllocInner;
use linked_list::DualLinkedList;

/// A calender queue.
///
/// This type acts as a sorter for entries of type E
/// that occure at a given point in time, represented by the
/// Duration type. This means that the `fetch_next`
/// method will allways return the entry with the smallest timestamp.
/// In general, this can be compared to a `BinaryHeap` where the entries
/// are a tupel (E, Duration) sorted by the Duration.
///
/// Note however that this datatype is optimized for use in a discrete
/// event simulation. Thus is supports O(1) inserts and removals, as
/// well as O(1) `fetch_next`. Note that this is a amorised analysis
/// assuming that the parameters are optimal for the given distribution
/// of event arrival times. Additionaly the `CQueue` does not allow for
/// the insertion of entries with a timestamp smaller that entries
/// that was last fetched (or `Duration::ZERO` initally).
pub struct CQueue<E> {
    #[allow(unused)]
    pub(crate) alloc: Box<CQueueAllocInner, Global>,

    // Parameters
    pub(crate) num_buckets: usize,
    pub(crate) size_buckets: Time,

    // Buckets
    pub(crate) zero_event_bucket: VecDeque<(E, Time, usize)>,
    pub(crate) buckets: Vec<DualLinkedList<E>>,

    pub(crate) head: usize,

    pub(crate) t_current: Time,
    pub(crate) t0: Time,
    pub(crate) t1: Time,
    pub(crate) t_all: Time,

    // Misc
    pub(crate) event_id: usize,
    pub(crate) len: usize,
}

type Time = u128;

/// A handle that identifies a event.
#[derive(Debug, PartialEq, Eq, Hash)]
pub struct EventHandle<E> {
    _phantom: PhantomData<E>,
    id: usize,
    time: u128,
}

impl<E> CQueue<E> {
    /// Returns a String describing the datatype and its parameters.
    #[must_use]
    pub fn descriptor(&self) -> String {
        format!(
            "CTimeVDeque({}, {:?})",
            self.num_buckets,
            Duration::from_nanos_u128(self.size_buckets)
        )
    }

    /// Returns the number of elements in the queue.
    #[must_use]
    pub fn len(&self) -> usize {
        self.len
    }

    /// Returns the number of element in the subset that is
    /// manage by the zero-event-time optimization.
    #[must_use]
    pub fn len_zero(&self) -> usize {
        self.zero_event_bucket.len()
    }

    /// Returns the number of elements in the subset that is
    /// not managed by the zero-event-time optimization.
    #[must_use]
    pub fn len_nonzero(&self) -> usize {
        self.len() - self.len_zero()
    }

    /// Indicates whether the queue is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Returns the timestamp of the last emitted event.
    /// This acts as a lower bound to the insertion of new events.
    #[must_use]
    pub fn time(&self) -> Duration {
        Duration::from_nanos_u128(self.t_current)
    }

    /// Creates a new parameteriszed `CQueue`.
    #[must_use]
    pub fn new(num_buckets: usize, size_buckets: Duration) -> Self {
        // essentialy t*n
        let t_all = size_buckets.as_nanos() * num_buckets as u128;

        let mut alloc = Box::new(CQueueAllocInner::new());

        Self {
            num_buckets,
            size_buckets: size_buckets.as_nanos(),

            zero_event_bucket: VecDeque::with_capacity(64),
            buckets: std::iter::repeat_with(|| DualLinkedList::new(alloc.handle()))
                .take(num_buckets)
                .collect(),
            head: 0,
            t_current: 0,

            t0: 0,
            t1: size_buckets.as_nanos(),

            t_all,

            alloc,
            event_id: 0,
            len: 0,
        }
    }

    ///
    /// Adds an event to the calenderqueue.
    ///
    /// Returns an event handle to cancel the event at will.
    ///
    /// # Panics
    ///
    /// This funtion panics if the timestamp violates the lower
    /// bound, defined by the timestamp of the last emitted event.
    ///
    pub fn add(&mut self, time: u128, event: E) -> EventHandle<E> {
        assert!(
            time >= self.t_current,
            "cannot add past event to calender queue",
        );

        self.len += 1;
        if time == self.t_current {
            let id = self.event_id;
            self.zero_event_bucket.push_back((event, time, id));
            self.event_id = id.wrapping_add(1);

            EventHandle {
                _phantom: PhantomData,
                id,
                time,
            }
        } else {
            // delta time ?

            let time_mod = time.rem(self.t_all);

            let index = time_mod / self.size_buckets;
            let index: usize = index as usize;
            let index = index % self.num_buckets;

            // find insert pos

            let id = self.event_id;
            self.buckets[index].add(event, time, id);
            self.event_id = id.wrapping_add(1);
            EventHandle {
                _phantom: PhantomData,
                id,
                time,
            }
        }
    }

    /// Removes an event from the `CQueue`
    #[allow(clippy::needless_pass_by_value)]
    pub fn cancel(&mut self, handle: EventHandle<E>) {
        if handle.time >= self.t_current {
            if handle.time == self.t_current {
                if let Some(i) = self.zero_event_bucket.iter().position(|v| v.2 == handle.id) {
                    self.zero_event_bucket.remove(i);
                    self.len -= 1;
                }
            } else {
                let time_mod = handle.time.rem(self.t_all);

                let index = time_mod / self.size_buckets;
                let index: usize = index as usize;
                let index = index % self.num_buckets;

                if self.buckets[index].cancel(&handle) {
                    self.len -= 1;
                }
            }
        }
    }

    ///
    /// Fetches the smalles event from the calender queue.
    ///
    /// # Panics
    ///
    /// This function assummes that the queue is not empty.
    /// If it is this function panics.
    ///
    pub fn fetch_next(&mut self) -> (E, Duration) {
        assert!(!self.is_empty(), "Cannot fetch from empty queue");

        if let Some((event, time, _)) = self.zero_event_bucket.pop_front() {
            self.len -= 1;
            return (event, Duration::from_nanos_u128(time));
        }

        // let mut num_skipped = 0;
        loop {
            // We skipped alot head
            // if num_skipped > self.buckets.len() {
            //     let next_event = self
            //         .buckets
            //         .iter()
            //         .map(|bucket| bucket.front_time())
            //         .min()
            //         .expect("must have at least one element");

            //     let delay = next_event - self.t0;
            //     let n = f64::floor(delay.as_secs_f64() / self.t.as_secs_f64()) as usize - 1;
            //     let d = self.t.as_secs_f64() * n as f64;
            //     let d = Duration::from_secs_f64(d);

            //     self.head = (self.head + n) & self.n;
            //     self.t0 += d;
            //     self.t1 += d;
            //     num_skipped = 0;
            // }

            // Move until full bucket is found.
            while self.buckets[self.head].is_empty() {
                self.head = (self.head + 1) % self.num_buckets;
                self.t0 += self.size_buckets;
                self.t1 += self.size_buckets;
            }

            // Bucket with > 0 elements found
            let min = self.buckets[self.head].front_time();
            if min > self.t1 {
                self.head = (self.head + 1) % self.num_buckets;
                self.t0 += self.size_buckets;
                self.t1 += self.size_buckets;
                // num_skipped += 1;
                continue;
            }

            self.t_current = min;

            // SAFTEY:
            // Bucket is non-empty, thus pop-min returns a valid value.
            self.len -= 1;
            return unsafe { self.buckets[self.head].pop_min().unwrap_unchecked() };
        }
    }
}

impl<E> Default for CQueue<E> {
    fn default() -> Self {
        Self::new(1024, Duration::from_millis(5))
    }
}

impl<E> Drop for CQueue<E> {
    fn drop(&mut self) {
        // Manually drop the DLL so that the alloc can be dropped last
        for dll in self.buckets.drain(..) {
            drop(dll);
        }
    }
}

impl<E: Debug> Debug for CQueue<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CQueue")
            .field("n", &self.num_buckets)
            .field("t", &self.size_buckets)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests;
