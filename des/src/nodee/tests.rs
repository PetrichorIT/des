use super::*;
use std::sync::Arc;

trait NetDevice: Send + Sync {
    fn mtu(&self) -> u16;
}
struct Ethernet {
    mtu: u16,
}
impl NetDevice for Obj<Ethernet> {
    fn mtu(&self) -> u16 {
        self.this().unwrap().mtu
    }
}

impl Object for Ethernet {
    fn views(r: &mut Registrar<Self>) {
        r.view::<dyn NetDevice>(|c| c);
    }
}

impl Query for dyn NetDevice {
    type View = Self;
}

fn eth(mtu: u16) -> Ethernet {
    Ethernet { mtu }
}

#[test]
fn main() {
    let (a, b) = (Arc::<Node>::default(), Arc::<Node>::default());
    let x = a.add(eth(1500));
    let y = b.add(eth(9000));
    a.merge(&b);
    a.merge(&b); // no-op
    b.merge(&a); // no-op

    assert!(a.same(&b));
    assert_eq!(x.node().get_all::<dyn NetDevice>().len(), 2);
    assert_eq!(y.node().get_all::<dyn NetDevice>().len(), 2);
    assert_eq!(y.cast::<dyn NetDevice>().unwrap().mtu(), 9000);

    // adding through a merged-away handle lands in the survivor
    b.add(eth(576));
    assert_eq!(a.get_all::<Ethernet>().len(), 3);

    // only a Ptr from the absorbed side remains: everything stays alive
    let (wa, wb) = (Arc::downgrade(&a), Arc::downgrade(&b));
    drop((a, b, x));
    assert_eq!(y.this().unwrap().mtu, 9000);
    assert_eq!(y.node().get_all::<Ethernet>().len(), 3);
    drop(y);
    assert!(wa.upgrade().is_none() && wb.upgrade().is_none()); // no leak

    // only a Ptr from the surviving side remains: absorbed shell may go
    let (a, b) = (Arc::<Node>::default(), Arc::<Node>::default());
    let x = a.add(eth(1));
    let y = b.add(eth(2));
    a.merge(&b);
    let y_ref = x.node().get_all::<Ethernet>()[1].clone();
    drop((a, b, y));
    assert_eq!(y_ref.this().unwrap().mtu, 2);

    // concurrent merges, adds and lookups
    // for _ in 0..500 {
    //     let aggs: Vec<Arc<Node>> = (0..4).map(|_| Default::default()).collect();
    //     let ptrs: Vec<_> = aggs.iter().map(|a| a.add(eth(100))).collect();
    //     std::thread::scope(|s| {
    //         s.spawn(|| {
    //             aggs[0].merge(&aggs[1]);
    //             aggs[2].merge(&aggs[0]);
    //         });
    //         s.spawn(|| {
    //             aggs[3].merge(&aggs[2]);
    //             aggs[1].merge(&aggs[3]);
    //         });
    //         s.spawn(|| {
    //             aggs[1].add(eth(200));
    //         });
    //         s.spawn(|| {
    //             for p in &ptrs {
    //                 assert!(p.this().is_some());
    //             }
    //         });
    //     });
    //     for p in &ptrs {
    //         assert_eq!(p.node().get_all::<Ethernet>().len(), 5);
    //     }
    // }
    println!("ok");
}
