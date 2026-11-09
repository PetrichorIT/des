use crate::{
    node::{Handler, HandlerId, ProcessingCtx, Ptr, schedule_node_activation_with_handler},
    time::SimTime,
};

pub fn two_gates(ha: &Ptr<impl Handler>, hb: &Ptr<impl Handler>) -> (Ptr<Gate>, Ptr<Gate>) {
    let mut a = Ptr::new_handler(Gate {
        next: None,
        handler: HandlerId::NULL,
    });
    let b = Ptr::new_handler(Gate {
        next: Some(a.clone()),
        handler: hb.id(),
    });
    b.attach(&hb);

    a.force_update(|v| {
        *v = Gate {
            next: Some(b.clone()),
            handler: ha.id(),
        }
    });
    a.attach(&ha);
    (a, b)
}

#[derive(Debug)]
pub struct Gate {
    next: Option<Ptr<Gate>>,
    handler: HandlerId,
}

impl Handler for Gate {
    fn id(&self) -> super::HandlerId {
        "core/gate".into()
    }

    fn receive(
        &self,
        ctx: ProcessingCtx,
        msg: crate::prelude::Message,
    ) -> Result<(), crate::Error> {
        if ctx.src().as_ref() == "" {
            // Incoming
            ctx.dispatch(msg, self.handler.clone());
        } else {
            // Outgoing
            schedule_node_activation_with_handler(
                msg,
                SimTime::now(),
                self.next.clone().unwrap().untyped(),
            );
        }
        Ok(())
    }
}
