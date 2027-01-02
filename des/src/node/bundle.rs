//! Objects that are wired to each other before they have a node.

use std::{
    any::{TypeId, type_name},
    collections::HashMap,
    fmt,
    iter::once,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU8, Ordering},
    },
};

use super::{
    BackLink, Home, Member, Node, ObjUID, Object, Ptr, Registrar, STATE_CREATED, View, Views,
};

/// One object that is ready to enter a node.
struct Staged {
    link: Arc<BackLink>,
    object: Arc<dyn Object>,
    views: Arc<Mutex<Views>>,
    ty: TypeId,
    ty_name: &'static str,
}

impl Staged {
    fn new<C: Object>(value: C) -> (Self, Ptr<C>) {
        let link = match value.me() {
            Some(me) => me.link.clone(),
            None => Arc::new(BackLink::empty()),
        };
        assert!(
            !link.claimed.swap(true, Ordering::AcqRel),
            "Me was already initialized: it can belong to one object only"
        );

        let obj = Arc::new(value);
        let mut r = Registrar {
            obj: obj.clone(),
            views: HashMap::default(),
        };
        r.view::<C>(|c| c);
        r.view::<dyn Object>(|c| c);
        C::views(&mut r);

        let staged = Staged {
            link: link.clone(),
            object: r.obj,
            views: Arc::new(Mutex::new(r.views)),
            ty: TypeId::of::<C>(),
            ty_name: type_name::<C>(),
        };
        (staged, Ptr::unattached(link, obj))
    }
}

impl fmt::Debug for Staged {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct(&format!("Staged::<{}>", self.ty_name))
            .field("views", &self.views)
            .field("link", &self.link)
            .finish_non_exhaustive()
    }
}

/// A group of objects that can hold [`Ptr`]s to each other without a node.
///
/// Before [`Node::attach_bundle`], `Deref`, `clone`, `cast`, `ptr_eq` and
/// `downgrade` work. Anything that needs the node or the `ObjUID` panics.
///
/// Objects that hold strong `Ptr`s to each other form a reference cycle. Use a
/// [`WeakPtr`](super::WeakPtr) for back edges.
#[derive(Debug, Default)]
pub struct Bundle {
    objects: Vec<Staged>,
}

impl Bundle {
    /// Creates a new bundle.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds an object. Its id is assigned when the bundle is attached.
    #[allow(clippy::missing_panics_doc)]
    pub fn add<C: Object>(&mut self, value: C) -> Ptr<C> {
        let (staged, ptr) = Staged::new(value);
        staged
            .link
            .staged
            .set(Arc::downgrade(&staged.views))
            .expect("a claimed link is staged once");
        self.objects.push(staged);
        ptr
    }
}

impl Node {
    /// Adss a node to the object.
    pub fn add<C: Object>(self: &Arc<Self>, value: C) -> Ptr<C> {
        // All user code (`views`) runs before the table lock is taken.
        let (staged, ptr) = Staged::new(value);
        self.attach_staged(once(staged));
        ptr.bind(self.clone());
        ptr
    }

    /// Attaches all objects of a bundle. Ids follow the order of
    /// [`Bundle::add`], and no lookup observes a partly attached bundle.
    pub fn attach_bundle(self: &Arc<Self>, bundle: Bundle) {
        self.attach_staged(bundle.objects.into_iter());
    }

    fn attach_staged(self: &Arc<Self>, objects: impl Iterator<Item = Staged>) {
        let mut table = self.table.write();
        for staged in objects {
            let uid = ObjUID {
                node: self.id,
                seq: table.next_obj_seq,
            };
            table.next_obj_seq += 1;

            // Lock order: table, then staged views. `Ptr::cast` never holds
            // the views while it takes a table lock.
            let mut views = staged.views.lock().unwrap_or_else(PoisonError::into_inner);
            for (id, arc) in views.drain() {
                table.views.entry(id).or_default().push(View {
                    owner: uid,
                    link: staged.link.clone(),
                    arc,
                });
            }
            let home = Home {
                uid,
                node: Arc::downgrade(self),
            };
            assert!(staged.link.home.set(home).is_ok(), "object attached twice");
            drop(views);

            table.members.push(Arc::new(Member {
                object: staged.object,
                link: staged.link,
                state: AtomicU8::new(STATE_CREATED),
                ty: staged.ty,
                ty_name: staged.ty_name,
            }));
        }
    }
}
