use crate::{
    channel::SendError,
    message::Message,
    node::{ctx, current},
    time::{Duration, SimTime},
};

/// Sends a message onto a given gate. The effects of this sending operation
/// will be observable directly, so an attached channel will be busy right after
/// the the call to `send`.
///
/// > *This function requires a node-context within the simulation*
///
/// # Errors
///
/// Returns an error if the attached channel cannot currently send the message.
#[allow(clippy::needless_pass_by_value)]
pub fn send(msg: impl Into<Message>, gate: &str) -> Result<(), SendError> {
    self::send_at(msg, gate, SimTime::now())
}

/// Sends a message onto a given gate with a delay. If the delay is nonzero
/// the effects will only be observable later on.
///
/// > *This function requires a node-context within the simulation*
/// # Errors
///
/// Returns an error if the attached channel cannot currently send the message.
#[allow(clippy::needless_pass_by_value)]
pub fn send_in(msg: impl Into<Message>, gate: &str, dur: Duration) -> Result<(), SendError> {
    let deadline = SimTime::now() + dur;
    self::send_at(msg, gate, deadline)
}
/// Sends a message onto a given gate at the specific time. This operation is
/// equivalent to [`send_in`].
///
/// > *This function requires a node-context within the simulation*
///
/// # Errors
///
/// Returns an error if the attached channel cannot currently send the message.
///
/// # Panics
///
/// Panics if the send time is in the past.
#[allow(clippy::needless_pass_by_value)]
pub fn send_at(msg: impl Into<Message>, gate: &str, send_time: SimTime) -> Result<(), SendError> {
    assert!(
        send_time >= SimTime::now(),
        "cannot send a message with a send_time {send_time:?}, less than the current simulation time {:?}",
        SimTime::now()
    );
    // (0) Cast the message.
    let msg: Message = msg.into();
    let gate = current().gate(gate);

    // (2) Send message using corresponding exec
    if let Some(gate) = gate {
        let ctx = ctx();
        gate.send_start(
            ctx.call_signature(),
            &ctx.timers_for(&gate),
            &ctx,
            msg,
            send_time,
        )
    } else {
        #[cfg(feature = "log-internal")]
        tracing::error!("Error: Could not find gate in current node");
        Err(SendError {
            msg,
            reason: "Gate not found".into(),
        })
    }
}
