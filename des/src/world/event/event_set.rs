#[cfg(not(feature = "cqueue"))]
pub(crate) use self::cqueue_impl::*;

#[cfg(not(feature = "cqueue"))]
mod default_impl {
    use crate::runtime::Builder;
    use crate::{
        runtime::{Application, EventId},
        time::SimTime,
    };
    use std::{
        cmp,
        collections::{BinaryHeap, VecDeque},
        marker,
    };

    #[derive(Debug)]
    pub(crate) struct EventNode<A>
    where
        A: Application,
    {
        /// The deadline timestamp for the event.
        pub(crate) time: SimTime,
        /// A runtime-specific unique identifier.
        pub(crate) id: EventId,
        /// The actual event.
        pub(crate) event: A::EventSet,

        /// A marker to preserve the type information concerning the application
        /// not only the Event set.
        pub(crate) _phantom: marker::PhantomData<A>,
    }

    impl<A> cmp::PartialEq for EventNode<A>
    where
        A: Application,
    {
        fn eq(&self, other: &Self) -> bool {
            self.id == other.id
        }
    }

    impl<A> cmp::Eq for EventNode<A> where A: Application {}

    impl<A> cmp::PartialOrd for EventNode<A>
    where
        A: Application,
    {
        fn partial_cmp(&self, other: &Self) -> Option<cmp::Ordering> {
            Some(self.cmp(other))
        }

        fn lt(&self, other: &Self) -> bool {
            other.time < self.time
        }

        fn le(&self, other: &Self) -> bool {
            other.time <= self.time
        }

        fn gt(&self, other: &Self) -> bool {
            other.time > self.time
        }

        fn ge(&self, other: &Self) -> bool {
            other.time >= self.time
        }
    }

    impl<A> cmp::Ord for EventNode<A>
    where
        A: Application,
    {
        fn cmp(&self, other: &Self) -> cmp::Ordering {
            // Inverted call should act as reverse
            other.time.cmp(&self.time)
        }
    }

    pub(crate) struct FutureEventSet<A>
    where
        A: Application,
    {
        heap: BinaryHeap<EventNode<A>>,
        zero_queue: VecDeque<EventNode<A>>,

        last_event_simtime: SimTime,
    }

    impl<A> FutureEventSet<A>
    where
        A: Application,
    {
        #[allow(clippy::unused_self)]
        pub(crate) fn descriptor(&self) -> String {
            "FutureEventSet::BinaryHeap()".to_string()
        }

        pub(crate) fn len(&self) -> usize {
            self.len_zero() + self.len_nonzero()
        }

        pub(crate) fn is_empty(&self) -> bool {
            self.heap.is_empty() && self.zero_queue.is_empty()
        }

        pub(crate) fn len_zero(&self) -> usize {
            self.zero_queue.len()
        }

        pub(crate) fn len_nonzero(&self) -> usize {
            self.heap.len()
        }

        pub(crate) fn new_with(options: &crate::SimBuilder) -> Self {
            Self {
                heap: BinaryHeap::with_capacity(64),
                zero_queue: VecDeque::with_capacity(32),

                last_event_simtime: options.start_time,
            }
        }

        //
        // clippy::let_and_return occures on not(feature = "metrics")
        // but would produce invalid code with feature "metrics"
        //
        #[allow(clippy::let_and_return)]
        #[allow(clippy::needless_pass_by_value)]
        #[allow(clippy::cast_precision_loss)]
        pub(crate) fn fetch_next(&mut self) -> (A::EventSet, SimTime) {
            let event = if let Some(event) = self.zero_queue.pop_front() {
                self.last_event_simtime = event.time;
                event
            } else {
                let event = self.heap.pop().expect("unreachable: fetch_next shall only be called with the guarantee that an event exists");
                self.last_event_simtime = event.time;
                event
            };

            (event.event, event.time)
        }

        #[allow(clippy::needless_pass_by_value)]
        pub(crate) fn add(&mut self, time: SimTime, event: impl Into<A::EventSet>) {
            assert!(
                time >= self.last_event_simtime,
                "Sorry we cannot timetravel yet"
            );

            let node = EventNode {
                id: 0,
                event: event.into(),
                time,

                _phantom: std::marker::PhantomData,
            };

            if self.last_event_simtime == time {
                self.zero_queue.push_back(node);
            } else {
                self.heap.push(node);
            }
        }
    }
}

#[cfg(feature = "cqueue")]
pub(crate) use self::cqueue_impl::*;

#[cfg(feature = "cqueue")]
mod cqueue_impl {
    use crate::time::SimTime;
    use des_cqueue::CQueue;
    use std::{fmt, time::Duration};

    pub(crate) struct FutureEventSet<E> {
        inner: CQueue<E>,
    }

    impl<E> FutureEventSet<E> {
        #[allow(clippy::unused_self)]
        pub(crate) fn descriptor(&self) -> String {
            format!("FutureEventSet::CQueue::{}", self.inner.descriptor())
        }

        pub(crate) fn len(&self) -> usize {
            self.inner.len()
        }

        pub(crate) fn is_empty(&self) -> bool {
            self.inner.is_empty()
        }

        pub(crate) fn rebuild_with(&mut self, options: &crate::SimBuilder) {
            if options.cqueue_num_buckets == 1024
                && options.cqueue_bucket_timespan == Duration::from_secs_f64(0.0025)
            {
                return;
            }

            let mut new = CQueue::new(options.cqueue_num_buckets, options.cqueue_bucket_timespan);
            while !self.is_empty() {
                let (event, time) = self.inner.fetch_next();
                new.add(time.as_nanos(), event);
            }
            self.inner = new;
        }

        #[allow(clippy::needless_pass_by_value)]
        pub(crate) fn fetch_next(&mut self) -> (E, SimTime) {
            let (event, time) = self.inner.fetch_next();
            (event, SimTime::from_duration(time))
        }

        #[allow(clippy::needless_pass_by_value)]
        pub(crate) fn add(&mut self, time: SimTime, event: impl Into<E>) {
            self.inner.add(u128::from(time.nanos()), event.into());
        }
    }

    unsafe impl<E: Send> Send for FutureEventSet<E> {}

    impl<E> Default for FutureEventSet<E> {
        fn default() -> Self {
            Self {
                inner: CQueue::new(1024, Duration::from_secs_f64(0.0025)),
            }
        }
    }

    impl<E> fmt::Debug for FutureEventSet<E> {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.debug_struct("CQueue").finish_non_exhaustive()
        }
    }
}
