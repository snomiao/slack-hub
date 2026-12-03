//! `slack ask` and `slack poll`: the message model they post and read back
//! (model.rs for ts/ask.ts, poll_model.rs for ts/poll.ts), and ts/tick.ts,
//! which `edit`/`tick` share with them.

// Not all of it is called yet: the handlers and `edit`/`tick` come next.
#[allow(dead_code)]
pub mod model;
#[allow(dead_code)]
pub mod poll_model;
#[allow(dead_code)]
pub mod tick;
#[cfg(test)]
mod corpus;
