use crate::{runtime::NetEvent, world::scheduler::EventKey};

/// A trait for valid priority queues.
pub trait PrioityQueue {
    /// Adds an event to the queue.
    fn push(&mut self, key: EventKey, event: NetEvent);
    /// Retrieves the next event from the queue.
    fn pop(&mut self) -> Option<(EventKey, NetEvent)>;
    /// Retrieves the key of next event from the queue without removing it.
    fn peek_time(&self) -> Option<EventKey>;
    /// Whether the queue is exceeded.
    fn is_empty(&self) -> bool;
    /// The length of the queue.
    fn len(&self) -> usize;
}

pub use self::bqueue::BQueue;
#[cfg(feature = "cqueue")]
pub use des_cqueue::CQueue;

#[cfg(feature = "cqueue")]
mod cqueue {
    use des_cqueue::CQueue;

    use crate::{runtime::NetEvent, time::SimTime, world::scheduler::EventKey};

    use super::PrioityQueue;

    impl PrioityQueue for CQueue<NetEvent> {
        fn push(&mut self, key: EventKey, event: NetEvent) {
            println!("sched event cqueu");
            self.add(key.0, event);
        }

        fn pop(&mut self) -> Option<(EventKey, NetEvent)> {
            (!CQueue::is_empty(self)).then(|| {
                let (e, t) = self.fetch_next();
                (SimTime(t), e)
            })
        }

        fn peek_time(&self) -> Option<EventKey> {
            todo!()
        }

        fn is_empty(&self) -> bool {
            CQueue::is_empty(self)
        }

        fn len(&self) -> usize {
            CQueue::len(self)
        }
    }
}

mod bqueue {

    use std::{cmp::Ordering, collections::BinaryHeap};

    use crate::{runtime::NetEvent, world::scheduler::EventKey};

    use super::PrioityQueue;

    /// A binary heap priority queue
    #[derive(Debug, Default)]
    pub struct BQueue {
        heap: BinaryHeap<Event>,
        seq_id: usize,
    }

    #[derive(Debug)]
    struct Event {
        key: EventKey,
        seq_id: usize,
        inner: NetEvent,
    }

    impl PartialEq for Event {
        fn eq(&self, other: &Self) -> bool {
            self.key == other.key && self.seq_id == other.seq_id
        }
    }

    impl Eq for Event {}

    impl PartialOrd for Event {
        fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
            Some(self.cmp(other))
        }
    }

    impl Ord for Event {
        fn cmp(&self, other: &Self) -> std::cmp::Ordering {
            match other.key.cmp(&self.key) {
                Ordering::Equal => other.seq_id.cmp(&self.seq_id),
                other => other,
            }
        }
    }

    // TODO: Check guarantees about insertion order

    impl PrioityQueue for BQueue {
        fn push(&mut self, key: EventKey, event: NetEvent) {
            self.seq_id += 1;
            self.heap.push(Event {
                key,
                inner: event,
                seq_id: self.seq_id,
            });
        }

        fn pop(&mut self) -> Option<(EventKey, NetEvent)> {
            self.heap.pop().map(|e| (e.key, e.inner))
        }

        fn peek_time(&self) -> Option<EventKey> {
            self.heap.peek().map(|v| v.key)
        }

        fn is_empty(&self) -> bool {
            self.heap.is_empty()
        }

        fn len(&self) -> usize {
            self.heap.len()
        }
    }

    #[cfg(test)]
    mod tests {
        use std::sync::Arc;

        use crate::{
            node::Node,
            runtime::{NodeEvent, NodeEventKind},
            time::SimTime,
        };

        use super::*;

        struct IdObject(u32);
        object!(IdObject);

        fn dummy(id: u32) -> NetEvent {
            let node = Arc::<Node>::default();
            node.add(IdObject(id));
            NetEvent::NodeEvent(NodeEvent {
                node,
                kind: NodeEventKind::Wakeup,
            })
        }

        fn id_of(event: NetEvent) -> u32 {
            match event {
                NetEvent::NodeEvent(n) => n.node.get_unique::<IdObject>().unwrap().0,
                _ => todo!(),
            }
        }

        #[test]
        fn min_heap() {
            let mut bq = BQueue::default();

            bq.push(1.0.into(), dummy(1));
            bq.push(3.0.into(), dummy(3));
            bq.push(2.0.into(), dummy(2));

            assert_eq!(bq.len(), 3);

            let a = bq.pop().unwrap();
            let b = bq.pop().unwrap();
            let c = bq.pop().unwrap();

            assert_eq!(
                [a.0, b.0, c.0],
                [SimTime::from(1.0), 2.0.into(), 3.0.into()]
            );
            assert_eq!([id_of(a.1), id_of(b.1), id_of(c.1)], [1, 2, 3]);
        }

        #[test]
        #[cfg(not(feature = "mpi"))]
        fn insertion_order() {
            let mut bq = BQueue::default();

            bq.push(1.0.into(), dummy(1));
            bq.push(2.0.into(), dummy(2));
            bq.push(2.0.into(), dummy(3));
            bq.push(2.0.into(), dummy(4));

            assert_eq!(bq.len(), 4);

            let a = bq.pop().unwrap();
            let b = bq.pop().unwrap();
            let c = bq.pop().unwrap();
            let d = bq.pop().unwrap();

            assert_eq!(
                [a.0, b.0, c.0, d.0],
                [SimTime::from(1.0), 2.0.into(), 2.0.into(), 2.0.into()]
            );
            assert_eq!(
                [id_of(a.1), id_of(b.1), id_of(c.1), id_of(d.1)],
                [1, 2, 3, 4]
            );
        }
    }
}
